//! Astroid-style multi-message thread view inside a single GPUI scroll container.
//!
//! GPUI patterns illustrated here:
//! - Lazy per-card mounting: collapsed messages are 100% pure GPUI (zero Blitz
//!   or Maildir I/O cost until expanded); collapsing drops GPU textures cleanly.
//! - Auto-height tiled `BlitzMailView` (`BlitzSizing::AutoHeight`) stacked
//!   alongside native GPUI `TextView` cards with no nested scrollbars.
//! - Scoped `key_context("ThreadView")` actions (`j`/`k`/`n`/`p`, `Enter`/`Space`,
//!   `e` expand/collapse all, `q`/`Esc` back to thread list).

use crate::attachments::{
    self, AttachmentMeta, AttachmentOp, attachment_icon, attachment_kind, format_size,
    list_attachments_from_file, render_attachment_name,
};
use crate::blitz_view::{BlitzMailView, BlitzSizing, BlitzViewEvent};
use crate::compose::ComposeStart;
use crate::config::{AppConfig, RecipientForm};
use crate::crypto::{self, InlinePgp, SigLevel, Signatures, inline_pgp};
use crate::dates;
use crate::event_card::{self, CardActions, EventEntry};
use crate::filters::{self, FilteredPart};
use crate::find::{count_matches_in_text, find_matches_in_text, highlight_html_matches};
use crate::icons::lucide_icon;
use crate::keymap;
use crate::mail::{HeaderField, load_email, plain_text_to_rich_html};
use crate::menu::{self, MenuItem, MenuRequest, MenuRun};
use crate::notmuch_db::{
    DbRevision, TagUpdate, ThreadDetail, ThreadMessageMeta, from_sender_query,
    load_thread_messages_if_changed,
};
use crate::perf;
use crate::recipients::{Recipient, Recipients, chips_that_fit};
use crate::subject::subject_changed;
use crate::thread_list::{
    TagBudget, fit_tags, render_more_tags, render_status_icons, render_tag_chip, text_em,
};
use crate::toolbar::{self, Tool, ToolbarColors};
use crate::wheel;
use crate::zoom::AppZoom;
use gpui_kit::component::{
    ActiveTheme, Sizable,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    scroll::Scrollbar,
    text::{TextView, TextViewState},
    tooltip::Tooltip,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use image::Frame;
use jiff::ZonedDateTime;
use smallvec::smallvec;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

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
    MutateMessagesTags {
        thread_id: String,
        message_ids: Vec<String>,
        add: Vec<String>,
        remove: Vec<String>,
        label: String,
    },
    PromptMessagesTags {
        thread_id: String,
        message_ids: Vec<String>,
        title: String,
        subtitle: String,
        current_tags: Vec<String>,
    },
    /// Open a new search tab for a query (e.g. `F` — more from this sender).
    OpenSearchNewTab(String),
    /// Right-click on a message header.
    OpenContextMenu(MenuRequest),
    /// A short message for the status toast (`is_error`).
    Toast(String, bool),
    /// Show a message's image attachments in the lightbox, from `items[index]`.
    PreviewAttachments {
        message_path: PathBuf,
        items: Vec<AttachmentMeta>,
        index: usize,
    },
    /// Perform an open / save / save-as / save-all action on a message's attachments.
    AttachmentAction {
        message_path: PathBuf,
        index: usize,
        name: String,
        op: AttachmentOp,
    },
    /// Open right-click context menu for an attachment chip or bar row.
    OpenAttachmentMenu {
        message_path: PathBuf,
        index: usize,
        name: String,
        /// An image the lightbox can show.
        previewable: bool,
        total_count: usize,
        position: Point<Pixels>,
    },
    /// Open the centered Attachments modal for the focused message (`A` or toolbar button).
    OpenAttachments {
        message_path: PathBuf,
        from: String,
        items: Vec<AttachmentMeta>,
        error: Option<String>,
    },
    /// Open a compose tab (reply, reply-all, forward, or edit draft).
    OpenCompose(ComposeStart),
}

/// A filtered part as shown: its output as selectable text (none if it failed).
struct FilteredView {
    part: FilteredPart,
    state: Option<(Entity<TextViewState>, Subscription)>,
}

/// The signature check of a loaded message (`crypto::verify_message`).
enum SigCheck {
    Checking,
    Done(Option<Signatures>),
    Failed(String),
}

struct LoadedMessage {
    /// Has a signed part: `sigs` tells how the check went.
    signed: bool,
    sigs: SigCheck,
    /// Has an encrypted part not decrypted yet.
    encrypted: bool,
    /// Only part of the message is (or was) encrypted.
    partly_encrypted: bool,
    /// Shown from its decrypted version.
    decrypted: bool,
    /// The subject inside the encryption, when decrypting revealed one
    /// (protected headers: the stored one may be a stand-in like "...").
    decrypted_subject: Option<String>,
    /// An armored PGP block in the text, which isn't checked (inline PGP).
    inline_pgp: Option<InlinePgp>,
    /// Persistent `TextViewState` entity built strictly from the email's genuine
    /// `text/plain` part (or `html2text` conversion for HTML-only emails).
    text_state: Option<Entity<TextViewState>>,
    /// Plain-text body string used for smart-case in-thread find and
    /// `StyledText` match highlighting when find is active.
    plain_text: String,
    /// Built strictly from the email's genuine `text/html` part, rendered by Blitz.
    blitz: Option<Entity<BlitzMailView>>,
    /// When a message has both HTML and plain-text parts, toggles between them (`H`).
    show_text: bool,
    /// Downloadable/openable MIME attachments parsed from this message.
    attachments: Vec<AttachmentMeta>,
    /// All RFC 5322 headers in original order, for the `.` panel.
    headers: Vec<HeaderField>,
    /// Calendar invites in the message, shown as cards above the body.
    events: Vec<EventEntry>,
    /// `[[part-filter]]` output, shown under the body (filled in once the
    /// filters have run in the background).
    filtered: Vec<FilteredView>,
    /// Keeps height-change observers alive for the lifetime of this loaded card.
    _subscriptions: Vec<Subscription>,
    /// Reading and parsing the message file (perf stats).
    parse_ms: f32,
    /// Thumbnails of the image attachments, while expanded (see `request_thumbnails`).
    thumbs: Thumbs,
}

/// A message's attachment thumbnails: made in the background once it is
/// expanded, freed when it collapses.
enum Thumbs {
    Idle,
    Pending,
    /// By attachment index; images that didn't decode are missing.
    Ready(HashMap<usize, Arc<RenderImage>>),
}

impl LoadedMessage {
    fn can_toggle(&self) -> bool {
        self.blitz.is_some() && self.text_state.is_some()
    }

    fn uses_blitz(&self) -> bool {
        !self.show_text && self.blitz.is_some()
            || (self.text_state.is_none() && self.blitz.is_some())
    }
}

/// A selectable text block in a card's meta panel, with the observer that
/// re-measures the card once its HTML has been parsed.
struct PanelText {
    state: Entity<TextViewState>,
    _sub: Subscription,
}

struct MessageSlot {
    meta: ThreadMessageMeta,
    expanded: bool,
    /// Show all RFC 5322 headers of this message (`.` toggle).
    show_headers: bool,
    /// Show full wrapped To / Cc recipients instead of single-line truncated (`,` toggle).
    wide_recipients: bool,
    /// All Headers panel, built from `loaded` while `show_headers` is on (see `sync_panels`).
    headers_panel: Option<PanelText>,
    /// `meta`'s To / Cc as people, for the recipient rows and chips.
    recipients: Rc<Recipients>,
    /// Window Y of the card top at the last paint.
    card_top: Rc<Cell<f32>>,
    /// Width of the recipient rows at the last paint (0 before), to fit the
    /// collapsed rows' chips.
    rcpt_width: Rc<Cell<f32>>,
    /// Distance from the card top to the body (header + meta panel) at the last
    /// paint, for find-in-thread scrolling; `None` until the body was painted.
    body_offset: Rc<Cell<Option<f32>>>,
    loaded: Option<Result<LoadedMessage, String>>,
    /// Decryption asked for (`d`, the button, or `[crypto] auto-decrypt`).
    decrypt_asked: bool,
    decrypting: bool,
    /// Why the last decryption failed (GnuPG's reason).
    decrypt_error: Option<String>,
}

impl MessageSlot {
    fn new(meta: ThreadMessageMeta, expanded: bool) -> Self {
        Self {
            recipients: Rc::new(Recipients::parse(&meta.to, &meta.cc)),
            meta,
            expanded,
            show_headers: false,
            wide_recipients: false,
            headers_panel: None,
            card_top: Rc::new(Cell::new(0.0)),
            rcpt_width: Rc::new(Cell::new(0.0)),
            body_offset: Rc::new(Cell::new(None)),
            loaded: None,
            decrypt_asked: false,
            decrypting: false,
            decrypt_error: None,
        }
    }

    /// Take a refreshed meta from notmuch. A Cc that only the parsed file gave
    /// (notmuch returned none) is kept while the file is the same.
    fn replace_meta(&mut self, mut meta: ThreadMessageMeta) {
        if meta.cc.is_empty() && same_maildir_file(&meta.path, &self.meta.path) {
            meta.cc = std::mem::take(&mut self.meta.cc);
        }
        if meta.to != self.meta.to || meta.cc != self.meta.cc {
            self.recipients = Rc::new(Recipients::parse(&meta.to, &meta.cc));
        }
        self.meta = meta;
    }
}

/// Whether two paths name the same maildir file: notmuch's flag sync
/// (`synchronize_flags`) renames a message when its tags change, moving it
/// from `new/` to `cur/` and rewriting the `:2,FLAGS` suffix, but its content
/// is unchanged, so what is already loaded and drawn for it stays.
fn same_maildir_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    let unique = |p: &Path| {
        let name = p.file_name()?.to_str()?;
        let base = name.split_once(':').map_or(name, |(base, _)| base);
        let sub = p.parent()?;
        if !matches!(sub.file_name()?.to_str()?, "new" | "cur") {
            return None;
        }
        Some((sub.parent()?.to_path_buf(), base.to_string()))
    };
    matches!((unique(a), unique(b)), (Some(x), Some(y)) if x == y)
}

/// The subject a message card shows: the one decrypting revealed, else the
/// stored one.
fn shown_subject(slot: &MessageSlot) -> &str {
    match &slot.loaded {
        Some(Ok(l)) => l.decrypted_subject.as_deref().unwrap_or(&slot.meta.subject),
        _ => &slot.meta.subject,
    }
}

pub struct ThreadView {
    focus_handle: FocusHandle,
    /// Link under the pointer in an HTML message, shown in the status bar,
    /// with the view it is in (see `shown_link`).
    hovered_link: Option<(EntityId, String)>,
    list_state: ListState,
    thread_id: String,
    subject: String,
    messages: Vec<MessageSlot>,
    focused_index: usize,
    /// Message IDs explicitly marked for bulk message-level actions (`t`, `T`, `v`).
    marked: HashSet<String>,
    /// Active visual range selection `(anchor_index, base_marked_before_visual)`.
    visual: Option<(usize, HashSet<String>)>,
    allow_remote_images: bool,
    default_use_textview: bool,
    find_open: bool,
    find_input: Entity<InputState>,
    _find_sub: Subscription,
    find_query: String,
    /// `(message_ix, local_match_ix)` pairs across all messages in thread order.
    find_matches: Vec<(usize, usize)>,
    find_cursor: usize,
    find_generation: u64,
    /// Match counts found in collapsed (unloaded) messages via background scan.
    collapsed_match_counts: HashMap<usize, usize>,
    scanning_collapsed: usize,
    find_debounce_task: Option<Task<()>>,
    /// Database revision this thread snapshot reflects (for auto-refresh).
    seen_rev: DbRevision,
    sync_generation: u64,
    sync_task: Option<Task<()>>,
    /// Re-renders every minute so relative dates ("5m ago") stay fresh.
    _clock: Task<()>,
    /// While a context-menu item runs: the messages it acts on (the one
    /// right-clicked, or the marked ones), instead of `target_messages`' choice.
    menu_targets: Option<Vec<String>>,
    /// How long notmuch took to load the thread (set by the opener; perf stats).
    pub load_ms: Option<f32>,
    /// Eased wheel and key scrolling of the message list.
    smooth: wheel::Smooth,
    /// The card element (Blitz body, selectable text) holding focus inside
    /// this view at the last render, checked after the next frame by
    /// `reclaim_dropped_focus`.
    inner_focus: Option<WeakFocusHandle>,
    /// Shown in the preview pane beside the list: no back button, and it
    /// leaves focus with the list when it opens.
    preview: bool,
    /// Width of the header row at the last layout, to fit its buttons.
    toolbar_width: Rc<Cell<Option<Pixels>>>,
}

/// Narrowest the subject gets beside the header buttons, in rems.
const SUBJECT_MIN_REM: f32 = 8.0;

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
        preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        if !preview {
            window.focus(&focus_handle, cx);
        }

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
                MessageSlot::new(meta, expanded)
            })
            .collect();

        for slot in messages.iter_mut() {
            if slot.expanded {
                Self::load_slot(slot, allow_remote_images, default_use_textview, cx);
            }
        }

        let list_state = ListState::new(messages.len(), ListAlignment::Top, px(400.0));
        if first_expanded > 0 {
            list_state.scroll_to_reveal_item(first_expanded);
        }

        let find_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Find in thread (smart case · Enter keeps · Esc clears)")
        });
        let find_sub = cx.subscribe_in(
            &find_input,
            window,
            |this, input, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let q = input.read(cx).value().to_string();
                    this.schedule_find_query(q, window, cx);
                }
                InputEvent::PressEnter { shift, .. } => {
                    let q = input.read(cx).value().to_string();
                    this.find_debounce_task = None;
                    if this.find_query != q {
                        this.on_find_query_changed(q, window, cx);
                    }
                    if *shift {
                        this.step_find_match(-1, window, cx);
                    } else if this.find_query.is_empty() {
                        this.clear_find(window, cx);
                    } else {
                        // Keep highlights active and return focus to ThreadView so n/p step matches.
                        window.focus(&this.focus_handle, cx);
                        cx.notify();
                    }
                }
                _ => {}
            },
        );

        Self {
            focus_handle,
            preview,
            toolbar_width: Rc::default(),
            inner_focus: None,
            hovered_link: None,
            list_state,
            thread_id: detail.thread_id,
            subject: detail.subject,
            messages,
            focused_index: first_expanded,
            marked: HashSet::new(),
            visual: None,
            allow_remote_images,
            default_use_textview,
            find_open: false,
            find_input,
            _find_sub: find_sub,
            find_query: String::new(),
            find_matches: Vec::new(),
            find_cursor: 0,
            find_generation: 0,
            collapsed_match_counts: HashMap::new(),
            scanning_collapsed: 0,
            find_debounce_task: None,
            seen_rev: detail.revision,
            sync_generation: 0,
            sync_task: None,
            _clock: dates::spawn_minute_tick(cx),
            menu_targets: None,
            load_ms: None,
            smooth: wheel::Smooth::default(),
        }
    }

    /// Re-measure the card of message `id` wherever it is now in the list:
    /// observers outlive list rebuilds that move messages.
    fn remeasure_message(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(ix) = self.messages.iter().position(|s| s.meta.id == id) {
            self.list_state.remeasure_items(ix..ix + 1);
            cx.notify();
        }
    }

    /// Blitz failed on message `id`: show its text instead, when it has one
    /// (else the HTML view's notice stays).
    fn html_failed(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(ix) = self.messages.iter().position(|s| s.meta.id == id)
            && let Some(Ok(loaded)) = &mut self.messages[ix].loaded
            && loaded.text_state.is_some()
        {
            loaded.show_text = true;
        }
        self.remeasure_message(id, cx);
    }

    fn load_slot(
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
        let msg_id = slot.meta.id.clone();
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

                let text_state = email.text_html.as_deref().map(|text_html| {
                    let id = msg_id.clone();
                    let state = cx.new(|cx| TextViewState::html(text_html, cx));
                    // Large (>4 KiB) bodies finish parsing on a background thread;
                    // re-measure this virtualized list item once the parsed text lands.
                    let last_rendered_len =
                        Rc::new(Cell::new(state.read(cx).rendered_text().as_str().len()));
                    subscriptions.push(cx.observe(&state, move |this, state, cx| {
                        let next_len = state.read(cx).rendered_text().as_str().len();
                        if next_len != last_rendered_len.get() {
                            last_rendered_len.set(next_len);
                            this.remeasure_message(&id, cx);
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
                let show_text = blitz.is_none()
                    || (text_state.is_some() && (default_use_textview || blitz_failed));
                LoadedMessage {
                    signed,
                    sigs: SigCheck::Checking,
                    encrypted,
                    partly_encrypted,
                    decrypted,
                    decrypted_subject,
                    inline_pgp: inline_pgp(&email.plain_text),
                    text_state,
                    plain_text: email.plain_text,
                    blitz,
                    show_text,
                    attachments: email.attachments,
                    headers: email.headers,
                    events,
                    filtered: Vec::new(),
                    _subscriptions: subscriptions,
                    parse_ms,
                    thumbs: Thumbs::Idle,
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
        if signed {
            Self::run_verify(msg_id, slot.meta.path.clone(), cx);
        }
        if encrypted
            && (slot.decrypt_asked || AppConfig::global(cx).auto_decrypt)
            && slot.decrypt_error.is_none()
        {
            Self::start_decrypt(slot, cx);
        }
        Self::request_thumbnails(slot, cx);
    }

    /// Start making the thumbnails of an expanded message's image attachments
    /// (`[display] attachment-thumbnails`), unless they are made or being made.
    fn request_thumbnails(slot: &mut MessageSlot, cx: &mut Context<Self>) {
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

    /// Free a collapsed message's thumbnails (GPU textures included).
    fn drop_thumbnails(loaded: &mut LoadedMessage, window: &mut Window) {
        if let Thumbs::Ready(map) = std::mem::replace(&mut loaded.thumbs, Thumbs::Idle) {
            for img in map.into_values() {
                let _ = window.drop_image(img);
            }
        }
    }

    /// Check the signatures of message `id` in the background (notmuch and
    /// GnuPG): the banner above its body shows how it went.
    fn run_verify(id: String, path: PathBuf, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let (vid, vpath) = (id.clone(), path.clone());
            let result = cx
                .background_executor()
                .spawn(async move { crypto::verify_message(&vid, &vpath) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(slot) = this.messages.iter_mut().find(|s| s.meta.id == id) else {
                    return;
                };
                if let Some(Ok(loaded)) = slot.loaded.as_mut() {
                    loaded.sigs = match result {
                        Ok(sigs) => SigCheck::Done(sigs),
                        Err(e) => SigCheck::Failed(e),
                    };
                }
                this.remeasure_message(&id, cx);
            });
        })
        .detach();
    }

    /// Decrypt the message of `slot` in the background (GnuPG may ask for
    /// the passphrase), then show it again from the plaintext.
    fn start_decrypt(slot: &mut MessageSlot, cx: &mut Context<Self>) {
        if slot.decrypting {
            return;
        }
        slot.decrypt_asked = true;
        slot.decrypting = true;
        slot.decrypt_error = None;
        let (id, path) = (slot.meta.id.clone(), slot.meta.path.clone());
        cx.spawn(async move |this, cx| {
            let (did, dpath) = (id.clone(), path.clone());
            let result = cx
                .background_executor()
                .spawn(async move { crypto::decrypt_message(&did, &dpath) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let (allow, use_tv) = (this.allow_remote_images, this.default_use_textview);
                let Some(slot) = this.messages.iter_mut().find(|s| s.meta.id == id) else {
                    return;
                };
                slot.decrypting = false;
                match result {
                    Ok(()) => {
                        // Read again: the body, attachments and signatures now
                        // come from the plaintext.
                        slot.loaded = None;
                        Self::load_slot(slot, allow, use_tv, cx);
                    }
                    Err(e) => slot.decrypt_error = Some(e),
                }
                this.remeasure_message(&id, cx);
            });
        })
        .detach();
    }

    /// Decrypt the focused message (`d`), or try again after a failure.
    fn decrypt_focused(&mut self, cx: &mut Context<Self>) {
        let ix = self.focused_index;
        let Some(slot) = self.messages.get_mut(ix) else {
            return;
        };
        if !matches!(&slot.loaded, Some(Ok(l)) if l.encrypted) {
            return;
        }
        Self::start_decrypt(slot, cx);
        self.list_state.remeasure_items(ix..ix + 1);
        cx.notify();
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
                Self::drop_thumbnails(loaded, window);
            }
        } else {
            self.expand_slot(index, cx);
        }
        self.list_state.remeasure_items(index..index + 1);
        if !self.find_query.is_empty() {
            self.rebuild_find_matches(cx);
        }
        cx.notify();
    }

    /// Expand message `ix`: load it, apply the remote-images setting and build its
    /// open meta panels. Callers re-measure and rebuild find matches.
    fn expand_slot(&mut self, ix: usize, cx: &mut Context<Self>) {
        let allow = self.allow_remote_images;
        let use_tv = self.default_use_textview;
        let Some(slot) = self.messages.get_mut(ix) else {
            return;
        };
        slot.expanded = true;
        Self::load_slot(slot, allow, use_tv, cx);
        Self::request_thumbnails(slot, cx);
        if let Some(Ok(loaded)) = &slot.loaded
            && let Some(blitz) = &loaded.blitz
        {
            let allow = allow && !loaded.decrypted;
            blitz.update(cx, |b, cx| b.set_allow_remote_images(allow, cx));
        }
        Self::sync_panels(slot, cx);
        self.collapsed_match_counts.remove(&ix);
    }

    fn toggle_expand_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let all_expanded = self.messages.iter().all(|m| m.expanded);
        let target = !all_expanded;

        for ix in 0..self.messages.len() {
            if target {
                self.expand_slot(ix, cx);
                continue;
            }
            let slot = &mut self.messages[ix];
            slot.expanded = false;
            if let Some(Ok(loaded)) = &mut slot.loaded {
                if let Some(blitz) = &loaded.blitz {
                    blitz.update(cx, |b, _| b.drop_cached_images(window));
                }
                Self::drop_thumbnails(loaded, window);
            }
        }
        if !self.messages.is_empty() {
            self.list_state.remeasure_items(0..self.messages.len());
        }
        if !self.find_query.is_empty() {
            self.rebuild_find_matches(cx);
        }
        cx.notify();
    }

    fn toggle_remote_images(&mut self, cx: &mut Context<Self>) {
        self.allow_remote_images = !self.allow_remote_images;
        let allow = self.allow_remote_images;
        for slot in &self.messages {
            if slot.expanded
                && let Some(Ok(loaded)) = &slot.loaded
                && let Some(blitz) = &loaded.blitz
            {
                let allow = allow && !loaded.decrypted;
                blitz.update(cx, |b, cx| b.set_allow_remote_images(allow, cx));
            }
        }
        cx.notify();
    }

    fn toggle_message_renderer(&mut self, index: usize, cx: &mut Context<Self>) {
        let mut toggled = false;
        if let Some(slot) = self.messages.get_mut(index)
            && let Some(Ok(loaded)) = &mut slot.loaded
            && loaded.can_toggle()
        {
            loaded.show_text = !loaded.show_text;
            toggled = true;
        }
        if toggled {
            self.list_state.remeasure_items(index..index + 1);
            if !self.find_query.is_empty() {
                self.rebuild_find_matches(cx);
            }
            cx.notify();
        }
    }

    fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_open = true;
        let input_focus = self.find_input.read(cx).focus_handle(cx);
        window.focus(&input_focus, cx);
        self.find_input.update(cx, |input, cx| {
            input.select_all(window, cx);
        });
        cx.notify();
    }

    fn clear_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_open = false;
        self.find_debounce_task = None;
        self.find_generation = self.find_generation.wrapping_add(1);
        self.scanning_collapsed = 0;
        self.collapsed_match_counts.clear();
        let had_query = !self.find_query.is_empty();
        self.find_query.clear();
        self.find_matches.clear();
        self.find_cursor = 0;
        if !self.find_input.read(cx).value().is_empty() {
            self.find_input.update(cx, |input, cx| {
                input.set_value(String::new(), window, cx);
            });
        }
        if had_query {
            self.sync_find_highlights(cx);
            if !self.messages.is_empty() {
                self.list_state.remeasure_items(0..self.messages.len());
            }
        }
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn schedule_find_query(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        self.find_debounce_task = None;
        if query.is_empty() {
            self.on_find_query_changed(query, window, cx);
            return;
        }
        self.find_debounce_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.find_debounce_task = None;
                this.on_find_query_changed(query, window, cx);
            });
        }));
    }

    fn on_find_query_changed(
        &mut self,
        query: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.find_query == query {
            return;
        }
        self.find_query = query;
        self.find_cursor = 0;
        self.collapsed_match_counts.clear();
        self.find_generation = self.find_generation.wrapping_add(1);

        if self.find_query.is_empty() {
            self.find_matches.clear();
            self.scanning_collapsed = 0;
            self.sync_find_highlights(cx);
            if !self.messages.is_empty() {
                self.list_state.remeasure_items(0..self.messages.len());
            }
            cx.notify();
            return;
        }

        self.rebuild_find_matches(cx);
        self.scan_collapsed_for_find(cx);
        if !self.find_matches.is_empty() {
            self.jump_to_current_find_match(window, cx);
        }
        cx.notify();
    }

    fn scan_collapsed_for_find(&mut self, cx: &mut Context<Self>) {
        let collapsed: Vec<(usize, PathBuf)> = self
            .messages
            .iter()
            .enumerate()
            .filter(|&(_ix, slot)| slot.loaded.is_none())
            .map(|(ix, slot)| (ix, slot.meta.path.clone()))
            .collect();
        self.scanning_collapsed = collapsed.len();
        if collapsed.is_empty() {
            return;
        }
        let generation = self.find_generation;
        let query = self.find_query.clone();
        let default_use_text = self.default_use_textview;
        cx.spawn(async move |this, cx| {
            let results: Vec<(usize, usize)> = cx
                .background_executor()
                .spawn(async move {
                    collapsed
                        .into_iter()
                        .filter_map(|(ix, path)| {
                            let email = load_email(&path).ok()?;
                            let use_blitz = email.html.is_some()
                                && !(email.text_html.is_some() && default_use_text);
                            let count = if use_blitz {
                                let html = email.html.as_deref().unwrap_or("");
                                highlight_html_matches(html, &query, None).1
                            } else {
                                count_matches_in_text(&email.plain_text, &query)
                            };
                            (count > 0).then_some((ix, count))
                        })
                        .collect()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.find_generation != generation {
                    return;
                }
                this.scanning_collapsed = 0;
                for (ix, count) in results {
                    if this.messages.get(ix).is_some_and(|s| s.loaded.is_none()) {
                        this.collapsed_match_counts.insert(ix, count);
                    }
                }
                this.rebuild_find_matches(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Recompute the ordered `(message_ix, local_match_ix)` table across all
    /// messages and push highlights into every expanded Blitz view.
    fn rebuild_find_matches(&mut self, cx: &mut Context<Self>) {
        let prev_target = self.find_matches.get(self.find_cursor).copied();
        let query = self.find_query.clone();
        let mut counts: Vec<usize> = Vec::with_capacity(self.messages.len());

        if query.is_empty() {
            self.find_matches.clear();
            self.find_cursor = 0;
            self.sync_find_highlights(cx);
            return;
        }

        for (ix, slot) in self.messages.iter().enumerate() {
            let count = match &slot.loaded {
                Some(Ok(loaded)) => {
                    if loaded.uses_blitz() {
                        if let Some(blitz) = &loaded.blitz {
                            blitz.update(cx, |b, cx| b.set_find_highlight(&query, None, cx))
                        } else {
                            0
                        }
                    } else {
                        count_matches_in_text(&loaded.plain_text, &query)
                    }
                }
                Some(Err(_)) => 0,
                None => self.collapsed_match_counts.get(&ix).copied().unwrap_or(0),
            };
            counts.push(count);
        }

        self.find_matches.clear();
        for (msg_ix, count) in counts.into_iter().enumerate() {
            for local_ix in 0..count {
                self.find_matches.push((msg_ix, local_ix));
            }
        }

        if self.find_matches.is_empty() {
            self.find_cursor = 0;
        } else if let Some(prev) = prev_target {
            self.find_cursor = self
                .find_matches
                .iter()
                .position(|&m| m == prev)
                .unwrap_or_else(|| self.find_cursor.min(self.find_matches.len() - 1));
        } else {
            // Start at the first match in or after the currently focused message.
            let focused = self.focused_index;
            self.find_cursor = self
                .find_matches
                .iter()
                .position(|&(m, _)| m >= focused)
                .unwrap_or(0);
        }

        self.sync_find_highlights(cx);
        if !self.messages.is_empty() {
            self.list_state.remeasure_items(0..self.messages.len());
        }
    }

    fn active_match_in_message(&self, msg_ix: usize) -> Option<usize> {
        if self.find_query.is_empty() {
            return None;
        }
        self.find_matches
            .get(self.find_cursor)
            .and_then(|&(m, local)| (m == msg_ix).then_some(local))
    }

    fn sync_find_highlights(&mut self, cx: &mut Context<Self>) {
        let query = self.find_query.clone();
        for (ix, slot) in self.messages.iter().enumerate() {
            if let Some(Ok(loaded)) = &slot.loaded
                && let Some(blitz) = &loaded.blitz
            {
                let active = if loaded.uses_blitz() {
                    self.active_match_in_message(ix)
                } else {
                    None
                };
                let q = if loaded.uses_blitz() {
                    query.as_str()
                } else {
                    ""
                };
                blitz.update(cx, |b, cx| {
                    b.set_find_highlight(q, active, cx);
                });
            }
        }
    }

    fn step_find_match(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let len = self.find_matches.len();
        if len == 0 {
            return;
        }
        self.find_cursor = ((self.find_cursor as isize + delta).rem_euclid(len as isize)) as usize;
        self.jump_to_current_find_match(window, cx);
        cx.notify();
    }

    fn jump_to_current_find_match(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&(msg_ix, local_ix)) = self.find_matches.get(self.find_cursor) else {
            return;
        };
        self.focused_index = msg_ix;

        // Auto-expand collapsed message containing the match.
        let needs_expand = self.messages.get(msg_ix).is_some_and(|s| !s.expanded);
        if needs_expand {
            self.expand_slot(msg_ix, cx);
            self.rebuild_find_matches(cx);
        } else {
            self.sync_find_highlights(cx);
        }

        let vb = self.list_state.viewport_bounds().size;
        let vh = f32::from(vb.height);
        let vw = f32::from(vb.width);
        let rem_px: f32 = window.rem_size().into();
        // Card header + meta panel above the body, as last painted. A card expanded
        // just now has not been painted: assume the header and a one-row meta panel.
        let body_top = self
            .messages
            .get(msg_ix)
            .and_then(|s| s.body_offset.get())
            .unwrap_or(4.5 * rem_px);

        // Determine the Y offset of the active match within card `msg_ix` so we
        // scroll straight to the match instead of jumping back to the top of a tall email.
        let match_target = self
            .messages
            .get(msg_ix)
            .and_then(|s| s.loaded.as_ref())
            .and_then(|r| r.as_ref().ok())
            .map(|loaded| {
                if loaded.uses_blitz() {
                    (loaded.blitz.clone(), None)
                } else {
                    let y = find_matches_in_text(&loaded.plain_text, &self.find_query)
                        .get(local_ix)
                        .map(|range| {
                            estimate_plain_text_match_y(
                                &loaded.plain_text,
                                range.start,
                                vw,
                                rem_px,
                                body_top,
                            )
                        });
                    (None, y)
                }
            });

        match match_target {
            Some((Some(blitz), _)) => {
                // Body top + top padding (~1rem) plus Blitz's laid-out match Y.
                let match_y = blitz
                    .update(cx, |b, _| b.active_match_y_logical())
                    .map(|y| y + body_top + rem_px);
                if let Some(y) = match_y {
                    let target_offset = (y - (vh * 0.35).max(80.0)).max(0.0);
                    self.smooth.stop();
                    self.list_state.scroll_to(ListOffset {
                        item_ix: msg_ix,
                        offset_in_item: px(target_offset),
                    });
                } else {
                    self.smooth.stop();
                    self.list_state.scroll_to_reveal_item(msg_ix);
                }
            }
            Some((None, Some(match_y))) => {
                let target_offset = (match_y - (vh * 0.35).max(80.0)).max(0.0);
                self.smooth.stop();
                self.list_state.scroll_to(ListOffset {
                    item_ix: msg_ix,
                    offset_in_item: px(target_offset),
                });
            }
            _ => {
                self.smooth.stop();
                self.list_state.scroll_to_reveal_item(msg_ix);
            }
        }
    }

    /// Notes a card element focused inside this view (one clicked in a body or
    /// selected text in) and checks it again once the next frame is drawn.
    fn watch_inner_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus_handle.is_focused(window) || !self.focus_handle.contains_focused(window, cx) {
            return;
        }
        let Some(focused) = window.focused(cx) else {
            return;
        };
        self.inner_focus = Some(focused.downgrade());
        let view = cx.entity().downgrade();
        window.on_next_frame(move |window, cx| {
            view.update(cx, |this, cx| this.reclaim_dropped_focus(window, cx))
                .ok();
        });
    }

    /// Takes focus back when the focused card left the drawn list (scrolled
    /// out of view, collapsed): GPUI would send keys to the window root, past
    /// this view's bindings, and scroll keys would stop working.
    fn reclaim_dropped_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inner) = self.inner_focus.take().and_then(|weak| weak.upgrade()) else {
            return;
        };
        // Focus moved on (find bar, a dialog, another view): not ours to undo.
        if !inner.is_focused(window) {
            return;
        }
        if self.focus_handle.contains_focused(window, cx) {
            self.inner_focus = Some(inner.downgrade());
        } else {
            window.focus(&self.focus_handle, cx);
        }
    }

    /// Whether any message of the thread is unread.
    pub fn has_unread(&self) -> bool {
        self.messages.iter().any(|s| s.meta.unread)
    }

    pub fn focus_thread(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
    }

    /// Update message tags and unread flags in place after a notmuch mutation.
    pub fn apply_tag_update(&mut self, update: &TagUpdate, cx: &mut Context<Self>) {
        if self.thread_id != update.thread_id {
            return;
        }
        // Invalidate any in-flight auto-refresh read from before this mutation.
        self.sync_generation = self.sync_generation.wrapping_add(1);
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

    /// Incrementally refresh this thread if external changes touched any of its
    /// messages (e.g. a new reply arrived or another client changed tags).
    pub fn on_db_revision(&mut self, rev: DbRevision, cx: &mut Context<Self>) {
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

    /// Rebuild the open meta panels after a refresh: To, Cc and Subject (own or
    /// the thread's) may have changed, and a reloaded message lost its headers panel.
    fn refresh_panels(&mut self, cx: &mut Context<Self>) {
        for ix in 0..self.messages.len() {
            let slot = &mut self.messages[ix];
            if slot.wide_recipients || slot.show_headers {
                Self::sync_panels(slot, cx);
                self.list_state.remeasure_items(ix..ix + 1);
            }
        }
    }

    fn toggle_archive_thread(&mut self, cx: &mut Context<Self>) {
        let in_inbox = self
            .messages
            .iter()
            .any(|m| m.meta.tags.iter().any(|t| t == "inbox"));
        let (add, remove, label) = if in_inbox {
            (
                Vec::new(),
                vec!["inbox".to_string()],
                "Archived".to_string(),
            )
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

    fn clear_marks(&mut self, cx: &mut Context<Self>) {
        if !self.marked.is_empty() || self.visual.is_some() {
            self.marked.clear();
            self.visual = None;
            cx.notify();
        }
    }

    fn mark_range(&mut self, a: usize, b: usize, base: &HashSet<String>) {
        if self.messages.is_empty() {
            return;
        }
        let mut next = base.clone();
        let lo = a.min(b).min(self.messages.len() - 1);
        let hi = a.max(b).min(self.messages.len() - 1);
        for slot in &self.messages[lo..=hi] {
            next.insert(slot.meta.id.clone());
        }
        self.marked = next;
    }

    fn set_focus(&mut self, index: usize, reveal: bool, cx: &mut Context<Self>) {
        if self.messages.is_empty() {
            self.focused_index = 0;
            return;
        }
        let clamped = index.min(self.messages.len() - 1);
        self.focused_index = clamped;
        if let Some((anchor, base)) = self.visual.clone() {
            self.mark_range(anchor, clamped, &base);
        }
        if reveal {
            // The message's header at the top, whichever way it moved (the
            // list's own "reveal" scrolls the least: down, it would only bring
            // the message's end into view, or not move at all).
            self.smooth.stop();
            self.list_state.scroll_to(ListOffset {
                item_ix: clamped,
                offset_in_item: px(0.0),
            });
        }
        cx.notify();
    }

    fn toggle_mark_at(&mut self, index: usize, advance: bool, cx: &mut Context<Self>) {
        let Some(slot) = self.messages.get(index) else {
            return;
        };
        self.visual = None;
        let id = slot.meta.id.clone();
        if !self.marked.remove(&id) {
            self.marked.insert(id);
        }
        if advance && index + 1 < self.messages.len() {
            self.set_focus(index + 1, true, cx);
        } else {
            cx.notify();
        }
    }

    fn toggle_mark_all(&mut self, cx: &mut Context<Self>) {
        self.visual = None;
        if self.messages.is_empty() {
            return;
        }
        let all_marked = self
            .messages
            .iter()
            .all(|s| self.marked.contains(&s.meta.id));
        if all_marked {
            self.marked.clear();
        } else {
            self.marked = self.messages.iter().map(|s| s.meta.id.clone()).collect();
        }
        cx.notify();
    }

    fn toggle_visual(&mut self, cx: &mut Context<Self>) {
        if self.messages.is_empty() {
            return;
        }
        if self.visual.take().is_some() {
            cx.notify();
            return;
        }
        let base = self.marked.clone();
        let anchor = self.focused_index.min(self.messages.len() - 1);
        self.mark_range(anchor, anchor, &base);
        self.visual = Some((anchor, base));
        cx.notify();
    }

    fn target_messages(&self) -> Vec<&MessageSlot> {
        if let Some(ids) = &self.menu_targets {
            return self
                .messages
                .iter()
                .filter(|s| ids.contains(&s.meta.id))
                .collect();
        }
        if !self.marked.is_empty() {
            let slots: Vec<&MessageSlot> = self
                .messages
                .iter()
                .filter(|s| self.marked.contains(&s.meta.id))
                .collect();
            if !slots.is_empty() {
                return slots;
            }
        }
        self.messages.get(self.focused_index).into_iter().collect()
    }

    fn toggle_tag_on_target_messages(
        &mut self,
        tag: &str,
        add_label: &str,
        remove_label: &str,
        cx: &mut Context<Self>,
    ) {
        let targets = self.target_messages();
        if targets.is_empty() {
            return;
        }
        let n = targets.len();
        let any_has = targets.iter().any(|s| s.meta.tags.iter().any(|t| t == tag));
        let message_ids: Vec<String> = targets.iter().map(|s| s.meta.id.clone()).collect();
        let (add, remove, base_label) = if any_has {
            (Vec::new(), vec![tag.to_string()], remove_label)
        } else {
            (vec![tag.to_string()], Vec::new(), add_label)
        };
        let label = if n > 1 {
            format!("{base_label} ({n} messages)")
        } else {
            base_label.to_string()
        };
        if self.visual.take().is_some() {
            cx.notify();
        }
        cx.emit(ThreadViewEvent::MutateMessagesTags {
            thread_id: self.thread_id.clone(),
            message_ids,
            add,
            remove,
            label,
        });
    }

    fn edit_tags_on_target_messages(&mut self, cx: &mut Context<Self>) {
        let targets = self.target_messages();
        if targets.is_empty() {
            return;
        }
        let n = targets.len();
        let message_ids: Vec<String> = targets.iter().map(|s| s.meta.id.clone()).collect();
        let mut tag_set: HashSet<String> = HashSet::new();
        for slot in &targets {
            for t in &slot.meta.tags {
                tag_set.insert(t.clone());
            }
        }
        let mut current_tags: Vec<String> = tag_set.into_iter().collect();
        current_tags.sort();
        let (title, subtitle) = if n == 1 {
            (
                "Edit message tags".to_string(),
                targets[0].meta.from.clone(),
            )
        } else {
            (
                format!("Edit tags ({n} messages)"),
                format!("{n} marked messages"),
            )
        };
        if self.visual.take().is_some() {
            cx.notify();
        }
        cx.emit(ThreadViewEvent::PromptMessagesTags {
            thread_id: self.thread_id.clone(),
            message_ids,
            title,
            subtitle,
            current_tags,
        });
    }

    /// Re-measure virtualized message cards and re-render expanded Blitz HTML
    /// views whenever application zoom changes.
    pub fn on_zoom_changed(&mut self, cx: &mut Context<Self>) {
        for slot in &self.messages {
            if slot.expanded
                && let Some(Ok(loaded)) = &slot.loaded
                && let Some(blitz) = &loaded.blitz
            {
                blitz.update(cx, |_, cx| cx.notify());
            }
        }
        self.list_state.remeasure();
        cx.notify();
    }

    /// Scrolls the message list by px (positive: down) and redraws.
    fn apply_scroll(&self, cx: &Context<Self>) -> wheel::ApplyScroll {
        let (list, view) = (self.list_state.clone(), cx.entity_id());
        Rc::new(move |down, cx| {
            list.scroll_by(px(down));
            cx.notify(view);
        })
    }

    fn scroll_by_px(&mut self, delta_down_px: f32, window: &mut Window, cx: &mut Context<Self>) {
        let apply = self.apply_scroll(cx);
        self.smooth.scroll(delta_down_px, apply, window, cx);
    }

    fn scroll_by_viewport_fraction(
        &mut self,
        fraction: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let viewport_h = f32::from(self.list_state.viewport_bounds().size.height).max(200.0);
        self.scroll_by_px(viewport_h * fraction, window, cx);
    }

    fn scroll_to_top(&mut self, cx: &mut Context<Self>) {
        self.smooth.stop();
        self.list_state.scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: px(0.0),
        });
        self.set_focus(0, false, cx);
    }

    fn scroll_to_bottom(&mut self, cx: &mut Context<Self>) {
        self.smooth.stop();
        self.list_state.scroll_to_end();
        let last = self.messages.len().saturating_sub(1);
        self.set_focus(last, false, cx);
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
                self.set_focus(ix, true, cx);
                return;
            }
        }
    }

    fn move_focus(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.messages.is_empty() {
            return;
        }
        let max = (self.messages.len() - 1) as isize;
        let next = (self.focused_index as isize + delta).clamp(0, max) as usize;
        self.set_focus(next, true, cx);
    }

    fn open_attachments_modal(&mut self, cx: &mut Context<Self>) {
        let Some(slot) = self.messages.get(self.focused_index) else {
            return;
        };
        let message_path = slot.meta.path.clone();
        let from = slot.meta.from.clone();
        let (items, error) = match &slot.loaded {
            Some(Ok(loaded)) => (loaded.attachments.clone(), None),
            _ => match list_attachments_from_file(&message_path) {
                Ok(list) => (list, None),
                Err(err) => (Vec::new(), Some(format!("{err:#}"))),
            },
        };
        cx.emit(ThreadViewEvent::OpenAttachments {
            message_path,
            from,
            items,
            error,
        });
    }

    fn focused_has_attachments(&self) -> bool {
        let Some(slot) = self.messages.get(self.focused_index) else {
            return false;
        };
        match &slot.loaded {
            Some(Ok(loaded)) => !loaded.attachments.is_empty(),
            _ => slot.meta.tags.iter().any(|t| t == "attachment"),
        }
    }

    fn reply_focused(&self, all: bool, cx: &mut Context<Self>) {
        let Some(slot) = self.messages.get(self.focused_index) else {
            return;
        };
        cx.emit(ThreadViewEvent::OpenCompose(ComposeStart::Reply {
            message_id: slot.meta.id.clone(),
            thread_id: self.thread_id.clone(),
            all,
        }));
    }

    fn forward_focused(&self, attached: bool, cx: &mut Context<Self>) {
        let Some(slot) = self.messages.get(self.focused_index) else {
            return;
        };
        cx.emit(ThreadViewEvent::OpenCompose(ComposeStart::Forward {
            message_id: slot.meta.id.clone(),
            thread_id: self.thread_id.clone(),
            attached,
        }));
    }

    fn edit_focused_draft(&self, cx: &mut Context<Self>) {
        let Some(slot) = self.messages.get(self.focused_index) else {
            return;
        };
        if !slot.meta.tags.iter().any(|t| t == "draft") {
            return;
        }
        cx.emit(ThreadViewEvent::OpenCompose(ComposeStart::Draft {
            message_id: slot.meta.id.clone(),
            thread_id: self.thread_id.clone(),
        }));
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
    fn sync_panels(slot: &mut MessageSlot, cx: &mut Context<Self>) {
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

    fn toggle_unread_targets(&mut self, cx: &mut Context<Self>) {
        self.toggle_tag_on_target_messages("unread", "Marked unread", "Marked read", cx);
    }

    fn toggle_flag_targets(&mut self, cx: &mut Context<Self>) {
        self.toggle_tag_on_target_messages("flagged", "Flagged", "Unflagged", cx);
    }

    fn spam_thread(&mut self, cx: &mut Context<Self>) {
        self.toggle_exclude_tag_thread("spam", "Marked thread spam", "Removed spam", cx);
    }

    fn delete_thread(&mut self, cx: &mut Context<Self>) {
        self.toggle_exclude_tag_thread("deleted", "Marked thread deleted", "Undeleted thread", cx);
    }

    /// Open message `ix`'s file as text in the system viewer.
    fn view_source(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(slot) = self.messages.get(ix) else {
            return;
        };
        let (path, id) = (slot.meta.path.clone(), slot.meta.id.clone());
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { attachments::write_message_source(&path, &id) })
                .await;
            let _ = this.update(cx, |_, cx| match res {
                Ok(file) => {
                    cx.open_with_system(&file);
                    cx.emit(ThreadViewEvent::Toast(
                        "Opened the message source".into(),
                        false,
                    ));
                }
                Err(err) => cx.emit(ThreadViewEvent::Toast(
                    format!("Could not open the source: {err:#}"),
                    true,
                )),
            });
        })
        .detach();
    }

    /// Right-click on message `ix`'s header: focuses it; on a marked message
    /// the tag entries act on the marked messages, else on this one alone.
    fn open_message_menu(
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
        let (can_toggle_html, shows_text, has_attachments) = match &slot.loaded {
            Some(Ok(l)) => (l.can_toggle(), l.show_text, !l.attachments.is_empty()),
            _ => (false, false, m.tags.iter().any(|t| t == "attachment")),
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
        if encrypted {
            items.push(item(
                "lock-open",
                "Decrypt".into(),
                key(&keymap::ThreadDecrypt),
                on_msg(|this, _, _, cx| this.decrypt_focused(cx)),
            ));
        }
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
            item(
                if expanded {
                    "fold-vertical"
                } else {
                    "unfold-vertical"
                },
                if expanded { "Collapse" } else { "Expand" }.into(),
                key(&keymap::ThreadToggleMessage),
                on_msg(|this, ix, window, cx| this.toggle_message(ix, window, cx)),
            ),
        ]);
        if can_toggle_html {
            items.push(item(
                "code-xml",
                if shows_text {
                    "Show HTML"
                } else {
                    "Show plain text"
                }
                .into(),
                key(&keymap::ThreadToggleHtml),
                on_msg(|this, ix, _, cx| this.toggle_message_renderer(ix, cx)),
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
            item(
                "fingerprint-pattern",
                "Copy message query".into(),
                None,
                copy("query", format!("id:{}", m.id)),
            ),
            item(
                "file-code",
                "View source".into(),
                None,
                on_msg(|this, ix, _, cx| this.view_source(ix, cx)),
            ),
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

    /// The right-click menu of a link in an HTML message: open it, copy it
    /// (a `mailto:` link's address without the scheme and parameters).
    fn open_link_menu(&mut self, href: String, position: Point<Pixels>, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        let mail = href
            .get(..7)
            .filter(|s| s.eq_ignore_ascii_case("mailto:"))
            .map(|_| href[7..].split('?').next().unwrap_or_default().to_string())
            .filter(|a| !a.is_empty());
        let (label, what, text) = match mail {
            Some(addr) => ("Copy email address", "address", addr),
            None => ("Copy link address", "link", href.clone()),
        };
        let open_url = href.clone();
        let items = vec![
            MenuItem::Item {
                icon: "external-link",
                label: "Open link".into(),
                shortcut: None,
                enabled: true,
                run: MenuRun::new(move |_, cx| cx.open_url(&open_url)),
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

    /// Open or close an event card's attendee list or description.
    fn toggle_event_part(
        &mut self,
        ix: usize,
        ev_ix: usize,
        description: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(Some(Ok(loaded))) = self.messages.get_mut(ix).map(|s| s.loaded.as_mut()) else {
            return;
        };
        let Some(entry) = loaded.events.get_mut(ev_ix) else {
            return;
        };
        if description {
            entry.show_description = !entry.show_description;
        } else {
            entry.show_people = !entry.show_people;
        }
        self.list_state.remeasure_items(ix..ix + 1);
        cx.notify();
    }

    fn toggle_headers_at(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.toggle_panel_at(ix, true, cx);
    }

    fn toggle_recipients_at(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.toggle_panel_at(ix, false, cx);
    }

    fn render_header(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        tools.push(Tool::button(
            "tv-undo",
            "undo-2",
            "Undo last tag change (u)",
            false,
            true,
            MenuRun::new(|window, cx| window.dispatch_action(Box::new(keymap::UndoTag), cx)),
        ));

        // Room left for the buttons: the row less its padding, the nav
        // buttons, the subject's least width, the position badge, the marks
        // pill, and the gaps between them.
        let nav_buttons = if self.preview { 2.0 } else { 3.0 };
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
        let open_menu: Rc<dyn Fn(MenuRequest, &mut Window, &mut App)> =
            Rc::new(move |req, _, cx| {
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
            .child(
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
            );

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
        // The focused card's border fades while focus is outside this view.
        let view_focused = self.focus_handle.contains_focused(window, cx);
        let marked = self.marked.contains(&slot.meta.id);
        let any_marked = !self.marked.is_empty();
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
        let date_label = dates::format_exact(
            slot.meta.date,
            ZonedDateTime::now().time_zone(),
            cfg.time_format,
        );
        let can_toggle =
            slot.expanded && matches!(&slot.loaded, Some(Ok(loaded)) if loaded.can_toggle());
        // The tags get what the header row leaves once the sender keeps a
        // few words and the toggle and date have their room; what doesn't
        // fit goes into a "+N" badge. When that row is too narrow for more
        // than a tag or two, the toggle and tags move to a second line under
        // the sender, where they have the card's width. Before the view is
        // measured, one line and four tags.
        let all_tags: Vec<&String> = slot
            .meta
            .tags
            .iter()
            .filter(|t| !cfg.is_tag_hidden(t))
            .collect();
        let is_icon = |t: &str| cfg.pill_icon(t).is_some();
        let mark_rem = if any_marked { 1.5 } else { 0.0 };
        // The sender's start: list and card padding, the card's border,
        // the thread indent, the mark box and the chevron.
        let lead_rem = 1.0 + 0.85 + indent_rems + mark_rem + 1.4;
        let (two_lines, shown) = match toolbar::to_rems(self.toolbar_width.get(), window) {
            Some(width) => {
                let icons = cfg
                    .resolve_status_slots(&slot.meta.tags)
                    .iter()
                    .filter(|s| s.is_some())
                    .count();
                let icons_rem = if icons == 0 { 0.0 } else { icons as f32 * 1.25 };
                let toggle_rem = if can_toggle {
                    text_em("Show Plain Text") * 0.75 + 1.75
                } else {
                    0.0
                };
                let date_rem = text_em(&date_label) * 0.75 + 0.5;
                // The row's other edge: card padding and border, list
                // padding and the scrollbar.
                let room = width - lead_rem - 1.0 - 0.85 - 1.0;
                let one_line = room - 6.0 - 0.75 - date_rem - toggle_rem - icons_rem;
                let fits = fit_tags(&all_tags, TagBudget::Width(one_line), is_icon);
                if one_line < 0.0 || (fits < all_tags.len() && one_line < 10.0) {
                    let second = room - toggle_rem - icons_rem;
                    (true, fit_tags(&all_tags, TagBudget::Width(second), is_icon))
                } else {
                    (false, fits)
                }
            }
            None => (false, fit_tags(&all_tags, TagBudget::Count(4), is_icon)),
        };
        for tag in &all_tags[..shown] {
            tags_el = tags_el.child(render_tag_chip(
                "msg-tag",
                ix,
                tag,
                cfg,
                theme.is_dark(),
                theme.muted_foreground,
            ));
        }
        if shown < all_tags.len() {
            let hidden: Vec<String> = all_tags[shown..].iter().map(|t| t.to_string()).collect();
            tags_el = tags_el.child(render_more_tags("msg-tag-more", ix, &hidden, cx));
        }
        let has_tag_line = !all_tags.is_empty()
            || cfg
                .resolve_status_slots(&slot.meta.tags)
                .iter()
                .any(|s| s.is_some());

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

        let mark_box = any_marked.then(|| {
            div()
                .id(("msg-mark-box", ix))
                .w_4()
                .h_4()
                .flex_shrink_0()
                .rounded_sm()
                .border_1()
                .border_color(if marked { theme.primary } else { theme.border })
                .bg(if marked {
                    theme.primary
                } else {
                    transparent_black()
                })
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    window.listener_for(view, move |this, _, window, cx| {
                        cx.stop_propagation();
                        window.focus(&this.focus_handle, cx);
                        this.toggle_mark_at(ix, false, cx);
                    }),
                )
                .when(marked, |el| {
                    el.child(
                        lucide_icon("check")
                            .size_3()
                            .text_color(theme.primary_foreground),
                    )
                })
        });

        let header_bg = if marked {
            theme.primary.opacity(0.16)
        } else if slot.expanded {
            theme.muted
        } else {
            theme.secondary
        };

        let sender = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .min_w_0()
            .flex_1()
            .when_some(mark_box, |el, box_el| el.child(box_el))
            .child(
                div()
                    .w(rems(0.9))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(chevron),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .text_sm()
                    .font_weight(from_weight)
                    .truncate()
                    .child(slot.meta.from.clone()),
            );
        let toggle = renderer_toggle.map(|btn| {
            div()
                .flex_shrink_0()
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(btn)
        });
        let date = div()
            .flex_shrink_0()
            .whitespace_nowrap()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(date_label);
        let header = div()
            .id(("msg-header", ix))
            .flex()
            .when(two_lines, |el| el.flex_col().gap_1p5())
            .when(!two_lines, |el| {
                el.flex_row().items_center().justify_between().gap_3()
            })
            .px_3()
            .py_2()
            .bg(header_bg)
            .hover(|s| {
                s.bg(if marked {
                    theme.primary.opacity(0.24)
                } else {
                    theme.list_hover
                })
            })
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Right,
                window.listener_for(view, move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    window.focus(&this.focus_handle, cx);
                    this.open_message_menu(ix, event.position, window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                window.listener_for(view, move |this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    if event.modifiers.control || event.modifiers.platform {
                        this.visual = None;
                        this.toggle_mark_at(ix, false, cx);
                        this.set_focus(ix, false, cx);
                    } else if event.modifiers.shift {
                        let anchor = this.focused_index;
                        let base = this.marked.clone();
                        this.visual = None;
                        this.mark_range(anchor, ix, &base);
                        this.set_focus(ix, false, cx);
                    } else {
                        this.toggle_message(ix, window, cx);
                    }
                }),
            )
            .map(|el| {
                if two_lines {
                    el.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            .child(sender)
                            .child(date),
                    )
                    .when(toggle.is_some() || has_tag_line, |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                // Under the sender, past the chevron.
                                .pl(rems(mark_rem + 1.4))
                                .when_some(toggle, |el, t| el.child(t))
                                .child(tags_el),
                        )
                    })
                } else {
                    el.child(sender).child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .flex_shrink_0()
                            .when_some(toggle, |el, t| el.child(t))
                            .child(tags_el)
                            .child(date),
                    )
                }
            });

        let mut card = div()
            .w_full()
            .flex()
            .flex_col()
            .rounded_md()
            .overflow_hidden()
            .border_1()
            .border_color(if focused && view_focused {
                theme.list_active_border
            } else if focused {
                theme.list_active_border.opacity(0.4)
            } else if marked {
                theme.primary
            } else {
                theme.border
            })
            .bg(theme.background)
            .child({
                let card_top = slot.card_top.clone();
                canvas(
                    move |bounds, _, _| card_top.set(f32::from(bounds.origin.y)),
                    |_, _, _, _| {},
                )
                .w_full()
                .h_0()
            })
            .child(header);

        if slot.expanded {
            let meta_panel: AnyElement = if slot.show_headers {
                let (header_count, raw_copy_text) = match &slot.loaded {
                    Some(Ok(loaded)) => {
                        let raw = loaded
                            .headers
                            .iter()
                            .map(|h| format!("{}: {}", h.name, h.raw))
                            .collect::<Vec<_>>()
                            .join("\n");
                        (loaded.headers.len(), raw)
                    }
                    _ => (0, String::new()),
                };
                let headers_state = slot.headers_panel.as_ref().map(|p| p.state.clone());
                // Shown instead of the headers when there are none to show.
                let headers_note = match &slot.loaded {
                    _ if headers_state.is_some() => None,
                    Some(Err(_)) => Some("Headers unavailable: the message failed to load"),
                    _ => Some("Loading headers…"),
                };
                div()
                    .w_full()
                    .px_3()
                    .py_2()
                    .bg(theme.secondary)
                    .border_t_1()
                    .border_color(theme.border)
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .pb_1()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.muted_foreground)
                                    .child(format!("All headers ({header_count})")),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .id(("msg-copy-headers", ix))
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_sm()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .hover(|s| {
                                                s.bg(theme.list_hover).text_color(theme.foreground)
                                            })
                                            .cursor_pointer()
                                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                                cx.stop_propagation();
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    raw_copy_text.clone(),
                                                ));
                                            })
                                            .child("Copy all"),
                                    )
                                    .child(
                                        div()
                                            .id(("msg-hide-headers", ix))
                                            .px_1p5()
                                            .py_0p5()
                                            .rounded_sm()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .hover(|s| {
                                                s.bg(theme.list_hover).text_color(theme.foreground)
                                            })
                                            .cursor_pointer()
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                window.listener_for(view, move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.toggle_headers_at(ix, cx);
                                                }),
                                            )
                                            .child("Hide headers (.)"),
                                    ),
                            ),
                    )
                    .when_some(headers_note, |el, note| {
                        el.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(note),
                        )
                    })
                    .when_some(headers_state, |el, state| {
                        el.child(
                            div()
                                .w_full()
                                .text_xs()
                                .text_color(theme.foreground)
                                .child(TextView::new(&state).scrollable(false).selectable(true)),
                        )
                    })
                    .into_any_element()
            } else {
                let wide = slot.wide_recipients;
                let has_to = !slot.meta.to.is_empty();
                let has_cc = !slot.meta.cc.is_empty();
                // Always shown (the toolbar title may be cut short); accented
                // when it says something the thread's doesn't.
                let own_subject = shown_subject(slot);
                let subject_is_new = subject_changed(own_subject, &self.subject);
                let own_subject = if own_subject.trim().is_empty() {
                    "(no subject)".to_string()
                } else {
                    own_subject.to_string()
                };
                let recipients = slot.recipients.clone();
                // Picking yourself out only helps among others.
                let accent_mine = recipients.to.len() + recipients.cc.len() > 1;
                let full_form = cfg.recipient_form == RecipientForm::Full;
                let copy_listener = |text: String, what: String| {
                    window.listener_for(view, move |_, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                        cx.emit(ThreadViewEvent::Toast(format!("Copied {what}"), false));
                    })
                };
                // A chip per person with the address on hover and a copy icon.
                // Wide (`,`): wrapped, then "Copy all"; else one line, cut
                // off, a click opening the wide one.
                // Collapsed: as many whole chips as the line holds, then "+N".
                let rem = f32::from(window.rem_size());
                let text_px = px(0.75 * rem);
                let measure = |text: &str, weight: FontWeight| -> f32 {
                    let run = TextRun {
                        len: text.len(),
                        font: Font {
                            weight,
                            ..font(theme.font_family.clone())
                        },
                        color: theme.foreground,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let line = window.text_system().shape_line(
                        SharedString::from(text.to_string()),
                        text_px,
                        &[run],
                        None,
                    );
                    f32::from(line.width())
                };
                let avail = slot.rcpt_width.get();
                let shown_count = |label: &str, list: &[Recipient]| -> usize {
                    if wide || avail <= 0.0 {
                        return list.len();
                    }
                    // Paddings, gaps and the dot box, in rems (see the chips below).
                    let label_w = measure(&format!("{label}:"), FontWeight::NORMAL) + 0.125 * rem;
                    let widths: Vec<f32> = list
                        .iter()
                        .map(|p| {
                            let text = if full_form { p.full() } else { p.label.clone() };
                            let weight = if p.mine && accent_mine {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            };
                            measure(&text, weight) + 1.25 * rem
                        })
                        .collect();
                    let badge =
                        |n: usize| measure(&format!("+{n}"), FontWeight::NORMAL) + 0.75 * rem;
                    // A little slack for rounding.
                    chips_that_fit(label_w, &widths, badge, avail - 2.0)
                };
                let chip_row = |id_tag: &'static str, label: &'static str, list: &[Recipient]| {
                    let shown = shown_count(label, list);
                    let mut row = div()
                        .id((id_tag, ix))
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_row()
                        .items_center()
                        .text_xs()
                        .map(|d| {
                            if wide {
                                d.flex_wrap()
                            } else {
                                d.overflow_hidden()
                                    .cursor_pointer()
                                    .tooltip(|window, cx| {
                                        Tooltip::new("Show full recipients (,)").build(window, cx)
                                    })
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        window.listener_for(view, move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.toggle_recipients_at(ix, cx);
                                        }),
                                    )
                            }
                        })
                        .child(
                            div()
                                .flex_shrink_0()
                                .mr_0p5()
                                .text_color(theme.muted_foreground)
                                .child(format!("{label}:")),
                        );
                    for (i, p) in list.iter().take(shown).enumerate() {
                        let group = SharedString::from(format!("{id_tag}-{ix}-{i}"));
                        let tip = if p.mine {
                            format!("{} (you)", p.mailbox())
                        } else {
                            p.mailbox()
                        };
                        row = row.child(
                            div()
                                .id(("rcpt", i))
                                .group(group.clone())
                                .flex_shrink_0()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .pl_1()
                                .rounded_sm()
                                .hover(|s| s.bg(theme.list_hover))
                                .map(|d| {
                                    if p.mine && accent_mine {
                                        d.text_color(theme.link).font_weight(FontWeight::SEMIBOLD)
                                    } else {
                                        d.text_color(theme.foreground)
                                    }
                                })
                                .tooltip(move |window, cx| {
                                    Tooltip::new(tip.clone()).build(window, cx)
                                })
                                .child(if full_form { p.full() } else { p.label.clone() })
                                .child(
                                    // A dot after each name (none after the last),
                                    // the copy icon in its place on hover: the
                                    // same box, so nothing moves.
                                    div()
                                        .id(("rcpt-copy", i))
                                        .relative()
                                        .size_3()
                                        .flex_shrink_0()
                                        .cursor_pointer()
                                        .tooltip(|window, cx| {
                                            Tooltip::new("Copy the address").build(window, cx)
                                        })
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            copy_listener(p.address.clone(), p.address.clone()),
                                        )
                                        .child(
                                            div()
                                                .absolute()
                                                .inset_0()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .text_color(theme.muted_foreground)
                                                .when(i + 1 == shown, |d| d.opacity(0.))
                                                .group_hover(group.clone(), |s| s.opacity(0.))
                                                .child("\u{2022}"),
                                        )
                                        .child(
                                            div()
                                                .absolute()
                                                .inset_0()
                                                .opacity(0.)
                                                .group_hover(group, |s| s.opacity(1.))
                                                .child(
                                                    lucide_icon("copy")
                                                        .size_3()
                                                        .text_color(theme.muted_foreground),
                                                ),
                                        ),
                                ),
                        );
                    }
                    if shown < list.len() {
                        let more = list.len() - shown;
                        row = row.child(
                            div()
                                .id("rcpt-more")
                                .flex_shrink_0()
                                .ml_1()
                                .px_1()
                                .rounded_sm()
                                .bg(theme.secondary)
                                .text_color(theme.muted_foreground)
                                .tooltip(move |window, cx| {
                                    Tooltip::new(format!("{more} more: show all (,)"))
                                        .build(window, cx)
                                })
                                .child(format!("+{more}")),
                        );
                    }
                    if wide && list.len() > 1 {
                        let what = format!("{} {label} addresses", list.len());
                        row = row.child(
                            div()
                                .id("rcpt-copy-all")
                                .ml_1()
                                .px_1()
                                .rounded_sm()
                                .text_color(theme.muted_foreground)
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.list_hover).text_color(theme.foreground))
                                .tooltip(move |window, cx| {
                                    Tooltip::new(format!(
                                        "Copy all {label} as \"Name <address>, …\""
                                    ))
                                    .build(window, cx)
                                })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    copy_listener(Recipients::joined(list), what),
                                )
                                .child("Copy all"),
                        );
                    }
                    row
                };

                div()
                    .w_full()
                    .px_3()
                    .py_1p5()
                    .bg(header_bg)
                    .border_t_1()
                    .border_color(theme.border)
                    .flex()
                    .flex_row()
                    .items_start()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .relative()
                            .when(!wide, |el| {
                                // The rows' width, for `shown_count` on the next frame.
                                let width = slot.rcpt_width.clone();
                                el.child(
                                    canvas(
                                        move |bounds, window, _| {
                                            let w = f32::from(bounds.size.width);
                                            if (width.get() - w).abs() > 0.5 {
                                                width.set(w);
                                                window.on_next_frame(|window, _| window.refresh());
                                            }
                                        },
                                        |_, _, _, _| {},
                                    )
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .w_full()
                                    .h_0(),
                                )
                            })
                            .when(has_to, |el| {
                                el.child(chip_row("msg-to", "To", &recipients.to))
                            })
                            .when(has_cc, |el| {
                                el.child(chip_row("msg-cc", "Cc", &recipients.cc))
                            })
                            .child(
                                div()
                                    .flex()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(div().flex_shrink_0().child("Subject:\u{a0}"))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .when(!wide, |el| el.truncate())
                                            .when(subject_is_new, |el| {
                                                // Primary is a fill color; link is
                                                // the readable one for text.
                                                el.text_color(theme.link)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                            })
                                            .child(own_subject),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .when(has_to || has_cc, |el| {
                                el.child(
                                    div()
                                        .id(("msg-toggle-rcpt-btn", ix))
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded_sm()
                                        .text_xs()
                                        .cursor_pointer()
                                        .when(wide, |d| {
                                            d.bg(theme.primary).text_color(theme.primary_foreground)
                                        })
                                        .when(!wide, |d| {
                                            d.text_color(theme.muted_foreground).hover(|s| {
                                                s.bg(theme.list_hover).text_color(theme.foreground)
                                            })
                                        })
                                        .tooltip(|window, cx| {
                                            Tooltip::new("Toggle full To/Cc recipients (,)")
                                                .build(window, cx)
                                        })
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            window.listener_for(view, move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.toggle_recipients_at(ix, cx);
                                            }),
                                        )
                                        .child(if wide { "Less" } else { "To/Cc" }),
                                )
                            })
                            .child(
                                div()
                                    .id(("msg-toggle-hdrs-btn", ix))
                                    .px_1p5()
                                    .py_0p5()
                                    .rounded_sm()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .hover(|s| s.bg(theme.list_hover).text_color(theme.foreground))
                                    .cursor_pointer()
                                    .tooltip(|window, cx| {
                                        Tooltip::new("Show all headers (.)").build(window, cx)
                                    })
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        window.listener_for(view, move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.toggle_headers_at(ix, cx);
                                        }),
                                    )
                                    .child("Headers"),
                            ),
                    )
                    .into_any_element()
            };

            card = card.child(meta_panel);

            if let Some(Ok(loaded)) = &slot.loaded {
                let now = ZonedDateTime::now();
                for (ev_ix, entry) in loaded.events.iter().enumerate() {
                    let toggle = |description: bool| {
                        Box::new(window.listener_for(view, move |this, _, _, cx| {
                            this.toggle_event_part(ix, ev_ix, description, cx);
                        }))
                            as Box<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>
                    };
                    let actions = CardActions {
                        toggle_people: toggle(false),
                        toggle_description: toggle(true),
                    };
                    card = card.child(event_card::render(
                        entry,
                        ix * 64 + ev_ix,
                        actions,
                        &now,
                        cfg.time_format,
                        cx,
                    ));
                }
            }

            // Records how far the body starts below the card top (see `card_top`
            // canvas above the header), for find-in-thread scrolling.
            let card_top = slot.card_top.clone();
            let body_offset = slot.body_offset.clone();
            card = card.child(
                canvas(
                    move |bounds, _, _| {
                        body_offset.set(Some(f32::from(bounds.origin.y) - card_top.get()));
                    },
                    |_, _, _, _| {},
                )
                .w_full()
                .h_0(),
            );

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
                            self.render_plain_body(
                                ix,
                                loaded,
                                text_state,
                                theme.border,
                                theme.foreground,
                            )
                        } else {
                            Self::render_empty_body(theme.border, theme.muted_foreground)
                        }
                    } else if let Some(text_state) = &loaded.text_state {
                        self.render_plain_body(
                            ix,
                            loaded,
                            text_state,
                            theme.border,
                            theme.foreground,
                        )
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
            // Crypto: what was decrypted or checked, then the body, or the
            // Decrypt panel in its place (before the parts in the clear when
            // only part of the message is encrypted).
            if let Some(Ok(loaded)) = &slot.loaded {
                for banner in Self::crypto_banners(ix, loaded, cx) {
                    card = card.child(banner);
                }
                if loaded.encrypted {
                    card = card.child(Self::render_encrypted_panel(
                        ix,
                        slot,
                        loaded,
                        view.clone(),
                        window,
                        cx,
                    ));
                }
            }
            let body_hidden =
                matches!(&slot.loaded, Some(Ok(l)) if l.encrypted && !l.partly_encrypted);
            if !body_hidden {
                card = card.child(body);
            }
            if let Some(Ok(loaded)) = &slot.loaded {
                for (fx, f) in loaded.filtered.iter().enumerate() {
                    card = card.child(Self::render_filtered_part(ix, fx, f, cx));
                }
                if !loaded.attachments.is_empty() {
                    let thumbs = match &loaded.thumbs {
                        Thumbs::Ready(map) if cfg.attachment_thumbnails => Some(map),
                        _ => None,
                    };
                    card = card.child(self.render_message_attachments(
                        ix,
                        &slot.meta.path,
                        &loaded.attachments,
                        thumbs,
                        view,
                        window,
                        cx,
                    ));
                }
            }
        }

        div()
            .w_full()
            .pl(rems(indent_rems))
            .child(card)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_message_attachments(
        &self,
        msg_ix: usize,
        message_path: &Path,
        attachments: &[AttachmentMeta],
        thumbs: Option<&HashMap<usize, Arc<RenderImage>>>,
        view: &Entity<Self>,
        window: &mut Window,
        cx: &App,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let total = attachments.len();
        let mut strip = div()
            .w_full()
            .px_3()
            .py_2()
            .bg(theme.secondary)
            .border_t_1()
            .border_color(theme.border)
            .flex()
            .flex_row()
            .flex_wrap()
            // Chips line up at the bottom, under the thumbnails.
            .items_end()
            .gap_1p5();
        // What the lightbox steps through: the images with a thumbnail.
        let gallery: Vec<AttachmentMeta> = attachments
            .iter()
            .filter(|a| thumbs.is_some_and(|m| m.contains_key(&a.index)))
            .cloned()
            .collect();

        for att in attachments {
            let icon_name = attachment_icon(&att.name, &att.mime);
            let kind = attachment_kind(&att.name, &att.mime);
            let size_label = format_size(att.size);
            let tip = format!(
                "{} · {kind} · {size_label} · Click: open · Shift+Click: save · Right-click: menu",
                att.name
            );
            let path_click = message_path.to_path_buf();
            let path_menu = message_path.to_path_buf();
            let name_click = att.name.clone();
            let name_menu = att.name.clone();
            let att_index = att.index;
            let previewable = attachments::wants_thumbnail(att);

            let chip = div()
                .id(("att-chip", (msg_ix << 12) | att.index))
                .flex()
                .flex_row()
                .items_center()
                .gap_1p5()
                .px_2()
                .py_1()
                .max_w(rems(22.0))
                .rounded_md()
                .bg(theme.background)
                .border_1()
                .border_color(theme.border)
                .hover(|s| s.bg(theme.list_hover))
                .cursor_pointer()
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                .on_mouse_down(
                    MouseButton::Left,
                    window.listener_for(view, move |_this, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        let op = if event.modifiers.shift {
                            AttachmentOp::Save
                        } else {
                            AttachmentOp::Open
                        };
                        cx.emit(ThreadViewEvent::AttachmentAction {
                            message_path: path_click.clone().to_path_buf(),
                            index: att_index,
                            name: name_click.clone(),
                            op,
                        });
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    window.listener_for(view, move |_this, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        cx.emit(ThreadViewEvent::OpenAttachmentMenu {
                            message_path: path_menu.clone().to_path_buf(),
                            index: att_index,
                            name: name_menu.clone(),
                            previewable,
                            total_count: total,
                            position: event.position,
                        });
                    }),
                )
                .child(
                    lucide_icon(icon_name)
                        .size_3p5()
                        .flex_shrink_0()
                        .text_color(theme.muted_foreground),
                )
                .child(
                    render_attachment_name(&att.name)
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(size_label),
                );
            let Some(thumb) = thumbs.and_then(|m| m.get(&att.index)) else {
                strip = strip.child(chip);
                continue;
            };
            // Shown at up to 240 × 120 (half its pixels: sharp on HiDPI), a
            // small image at its own size.
            let size = thumb.size(0);
            let (w, h) = (size.width.0 as f32, size.height.0 as f32);
            let scale = (240.0 / w).min(120.0 / h).min(1.0);
            let (path_open, name_open) = (message_path.to_path_buf(), att.name.clone());
            let items = gallery.clone();
            let at = gallery
                .iter()
                .position(|a| a.index == att.index)
                .unwrap_or(0);
            let thumb_tip = format!("{} · Click: preview · Shift+Click: save", att.name);
            strip = strip.child(
                div()
                    .flex()
                    .flex_col()
                    // Centred over its chip (a portrait image is narrower).
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .id(("att-thumb", (msg_ix << 12) | att.index))
                            .group("att-thumb")
                            .w(px(w * scale))
                            .h(px(h * scale))
                            .rounded_md()
                            .overflow_hidden()
                            .border_1()
                            .border_color(theme.border)
                            // Hover: the accent border, the image a touch dimmed.
                            .hover(|s| s.border_color(theme.ring))
                            .cursor_pointer()
                            .tooltip(move |window, cx| {
                                Tooltip::new(thumb_tip.clone()).build(window, cx)
                            })
                            .on_mouse_down(
                                MouseButton::Left,
                                window.listener_for(
                                    view,
                                    move |_this, event: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        if event.modifiers.shift {
                                            cx.emit(ThreadViewEvent::AttachmentAction {
                                                message_path: path_open.clone(),
                                                index: att_index,
                                                name: name_open.clone(),
                                                op: AttachmentOp::Save,
                                            });
                                        } else {
                                            cx.emit(ThreadViewEvent::PreviewAttachments {
                                                message_path: path_open.clone(),
                                                items: items.clone(),
                                                index: at,
                                            });
                                        }
                                    },
                                ),
                            )
                            // The image's own corners: the box's clip is square.
                            .child(
                                img(thumb.clone())
                                    .size_full()
                                    .rounded_md()
                                    .group_hover("att-thumb", |s| s.opacity(0.85)),
                            ),
                    )
                    .child(chip),
            );
        }

        if total > 1 {
            let path_all = message_path.to_path_buf();
            strip = strip.child(
                div()
                    .id(("att-save-all", msg_ix))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .bg(theme.muted)
                    .hover(|s| s.bg(theme.list_hover))
                    .cursor_pointer()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .tooltip(move |window, cx| {
                        Tooltip::new(format!("Save all {total} attachments")).build(window, cx)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        window.listener_for(view, move |_this, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(ThreadViewEvent::AttachmentAction {
                                message_path: path_all.clone(),
                                index: 0,
                                name: String::new(),
                                op: AttachmentOp::SaveAll,
                            });
                        }),
                    )
                    .child(
                        lucide_icon("download")
                            .size_3p5()
                            .text_color(theme.muted_foreground),
                    )
                    .child(format!("Save all ({total})")),
            );
        }

        strip
    }

    fn render_plain_body(
        &self,
        msg_ix: usize,
        loaded: &LoadedMessage,
        text_state: &Entity<TextViewState>,
        border: Hsla,
        fg: Hsla,
    ) -> AnyElement {
        if !self.find_query.is_empty() {
            let matches = find_matches_in_text(&loaded.plain_text, &self.find_query);
            if !matches.is_empty() {
                let active_local = self.active_match_in_message(msg_ix);
                let highlights: Vec<(std::ops::Range<usize>, HighlightStyle)> = matches
                    .into_iter()
                    .enumerate()
                    .map(|(local_ix, range)| {
                        let is_cur = active_local == Some(local_ix);
                        let style = if is_cur {
                            HighlightStyle {
                                background_color: Some(rgba(0xff9632ff).into()),
                                color: Some(rgba(0x000000ff).into()),
                                ..Default::default()
                            }
                        } else {
                            HighlightStyle {
                                background_color: Some(rgba(0xffe066ff).into()),
                                color: Some(rgba(0x000000ff).into()),
                                ..Default::default()
                            }
                        };
                        (range, style)
                    })
                    .collect();
                return div()
                    .w_full()
                    .p_4()
                    .border_t_1()
                    .border_color(border)
                    .text_sm()
                    .text_color(fg)
                    .child(StyledText::new(loaded.plain_text.clone()).with_highlights(highlights))
                    .into_any_element();
            }
        }
        Self::render_textview_body(text_state, border)
    }

    fn render_find_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let border = theme.border;
        let bg = theme.secondary;
        let fg = theme.foreground;
        let muted_fg = theme.muted_foreground;
        let hover_bg = theme.list_hover;
        let danger = theme.danger;

        let total = self.find_matches.len();
        let has_query = !self.find_query.is_empty();
        let (counter_text, no_matches) = if !has_query {
            (String::new(), false)
        } else if total > 0 {
            let cur = self.find_cursor.min(total - 1) + 1;
            let suffix = if self.scanning_collapsed > 0 {
                format!(" (+{} collapsed…)", self.scanning_collapsed)
            } else {
                String::new()
            };
            (format!("{cur}/{total}{suffix}"), false)
        } else if self.scanning_collapsed > 0 {
            (
                format!("Searching {} collapsed…", self.scanning_collapsed),
                false,
            )
        } else {
            ("No matches".to_string(), true)
        };

        let nav_btn = |id: &'static str, icon: &'static str, tip: &'static str, enabled: bool| {
            div()
                .id(id)
                .w_6()
                .h_6()
                .rounded_sm()
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .text_color(muted_fg)
                .when(!enabled, |el| el.opacity(0.35))
                .when(enabled, |el| {
                    el.cursor_pointer()
                        .hover(move |s| s.bg(hover_bg).text_color(fg))
                        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                })
                .child(lucide_icon(icon).size_3p5())
        };

        div()
            .id("thread-find-bar")
            .key_context("FindBar")
            .on_action(cx.listener(|this, _: &keymap::FindEscape, window, cx| {
                this.clear_find(window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ThreadFind, window, cx| {
                this.open_find(window, cx);
            }))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_4()
            .py_1p5()
            .bg(bg)
            .border_b_1()
            .border_color(border)
            .child(
                lucide_icon("search")
                    .size_4()
                    .flex_shrink_0()
                    .text_color(muted_fg),
            )
            .child(
                div()
                    .w(rems(22.0))
                    .max_w_full()
                    .child(Input::new(&self.find_input).small().cleanable(true)),
            )
            .when(!counter_text.is_empty(), |el| {
                el.child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if no_matches { danger } else { muted_fg })
                        .child(counter_text),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_0p5()
                    .child(
                        nav_btn("find-prev", "chevron-up", "Previous match (p)", total > 0).when(
                            total > 0,
                            |el| {
                                el.on_click(cx.listener(|this, _, window, cx| {
                                    this.step_find_match(-1, window, cx);
                                }))
                            },
                        ),
                    )
                    .child(
                        nav_btn("find-next", "chevron-down", "Next match (n)", total > 0).when(
                            total > 0,
                            |el| {
                                el.on_click(cx.listener(|this, _, window, cx| {
                                    this.step_find_match(1, window, cx);
                                }))
                            },
                        ),
                    )
                    .child(
                        nav_btn("find-close", "x", "Clear find (Esc)", true).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.clear_find(window, cx);
                            },
                        )),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .text_right()
                    .text_xs()
                    .text_color(muted_fg)
                    .truncate()
                    .child("smart case · Enter keeps · n/p step · Esc clears"),
            )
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

    /// One line above the body: an icon in `color`, the text, and on hover
    /// the details.
    fn crypto_banner(
        id: (&'static str, usize),
        icon: &'static str,
        color: Hsla,
        text: String,
        strong: bool,
        details: Option<String>,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_4()
            .py_1p5()
            .border_t_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.foreground)
            .when_some(details, |el, details| {
                el.tooltip(move |window, cx| Tooltip::new(details.clone()).build(window, cx))
            })
            .child(lucide_icon(icon).size_4().flex_shrink_0().text_color(color))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(strong, |el| el.font_weight(FontWeight::SEMIBOLD))
                    .child(text),
            )
            .into_any_element()
    }

    /// Decrypted, partly encrypted, and the signature check, as in notmuch-tauri.
    fn crypto_banners(ix: usize, loaded: &LoadedMessage, cx: &App) -> Vec<AnyElement> {
        let theme = cx.theme();
        let mut out = Vec::new();
        if loaded.decrypted {
            // Only HTML can load remote content.
            let remote = loaded.blitz.is_some();
            out.push(Self::crypto_banner(
                ("crypto-decrypted", ix),
                "lock-open",
                theme.primary,
                format!(
                    "Decrypted{}",
                    if remote {
                        " · remote content stays blocked in encrypted mail"
                    } else {
                        ""
                    }
                ),
                false,
                None,
                cx,
            ));
        }
        if loaded.partly_encrypted {
            out.push(Self::crypto_banner(
                ("crypto-partial", ix),
                "triangle-alert",
                theme.warning,
                format!(
                    "Only part of this message {} encrypted: the rest came unencrypted and may not be from the same sender",
                    if loaded.encrypted { "is" } else { "was" }
                ),
                false,
                None,
                cx,
            ));
        }
        if let Some(kind) = loaded.inline_pgp {
            let (icon, text) = match kind {
                InlinePgp::Encrypted => (
                    "lock",
                    "Inline PGP: the encrypted block in this text is not decrypted here",
                ),
                InlinePgp::Signed => (
                    "shield-alert",
                    "Inline PGP: the signature in this text is not checked",
                ),
            };
            out.push(Self::crypto_banner(
                ("crypto-inline", ix),
                icon,
                theme.warning,
                text.to_string(),
                false,
                Some(
                    "Only PGP/MIME and S/MIME mail is decrypted and verified. Treat the block, \
                     and any text around it, as unverified."
                        .to_string(),
                ),
                cx,
            ));
        }
        if loaded.signed {
            let banner = match &loaded.sigs {
                SigCheck::Checking => Some((
                    "shield",
                    theme.muted_foreground,
                    "Checking signature…".to_string(),
                    false,
                    None,
                )),
                SigCheck::Failed(e) => Some((
                    "shield-alert",
                    theme.warning,
                    format!("Could not check the signature: {e}"),
                    false,
                    None,
                )),
                SigCheck::Done(None) => None,
                SigCheck::Done(Some(s)) => {
                    let (icon, color) = match s.level {
                        SigLevel::Good => ("shield-check", theme.success),
                        SigLevel::Warn => ("shield-alert", theme.warning),
                        SigLevel::Bad => ("shield-x", theme.danger),
                    };
                    let what = if s.whole {
                        "The whole message is signed."
                    } else {
                        "Only part of the message is signed; the rest could be from anyone."
                    };
                    let details = s
                        .details
                        .iter()
                        .map(String::as_str)
                        .chain([what])
                        .collect::<Vec<_>>()
                        .join("\n");
                    Some((
                        icon,
                        color,
                        s.summary.clone(),
                        s.level == SigLevel::Bad,
                        Some(details),
                    ))
                }
            };
            if let Some((icon, color, text, strong, details)) = banner {
                out.push(Self::crypto_banner(
                    ("crypto-sig", ix),
                    icon,
                    color,
                    text,
                    strong,
                    details,
                    cx,
                ));
            }
        }
        out
    }

    /// In place of an encrypted body: what is encrypted, and the Decrypt button.
    fn render_encrypted_panel(
        ix: usize,
        slot: &MessageSlot,
        loaded: &LoadedMessage,
        view: Entity<Self>,
        window: &mut Window,
        cx: &App,
    ) -> AnyElement {
        let theme = cx.theme();
        let key = menu::shortcut(window, &keymap::ThreadDecrypt, None)
            .map(|k| format!(" ({k})"))
            .unwrap_or_default();
        let text: AnyElement = if slot.decrypting {
            div()
                .text_color(theme.muted_foreground)
                .child("Decrypting… GnuPG may ask for your passphrase.")
                .into_any_element()
        } else {
            let message = match &slot.decrypt_error {
                Some(e) => e.clone(),
                None if loaded.partly_encrypted => {
                    "Part of this message is encrypted (shown after decrypting).".to_string()
                }
                None => "This message is encrypted.".to_string(),
            };
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .text_color(if slot.decrypt_error.is_some() {
                            theme.danger
                        } else {
                            theme.foreground
                        })
                        .child(message),
                )
                .child(
                    Button::new(("decrypt-msg", ix))
                        .xsmall()
                        .primary()
                        .label(format!(
                            "{}{key}",
                            if slot.decrypt_error.is_some() {
                                "Try again"
                            } else {
                                "Decrypt"
                            }
                        ))
                        .on_click(window.listener_for(&view, move |this, _, _, cx| {
                            this.focused_index = ix;
                            this.decrypt_focused(cx);
                        })),
                )
                .into_any_element()
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .px_4()
            .py_3()
            .border_t_1()
            .border_color(theme.border)
            .text_sm()
            .child(
                lucide_icon("lock")
                    .size_5()
                    .flex_shrink_0()
                    .text_color(theme.muted_foreground),
            )
            .child(text)
            .into_any_element()
    }

    /// A `[[part-filter]]`'s output: what it shows, then the text (or why it failed).
    fn render_filtered_part(ix: usize, fx: usize, f: &FilteredView, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let label = match &f.part.name {
            Some(name) => format!("{name} · {}", f.part.mime),
            None => f.part.mime.clone(),
        };
        let tip = format!("Shown by: {}", f.part.command);
        let head = div()
            .id(("part-filter-head", ix * 64 + fx))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_4()
            .pt_2()
            .text_xs()
            .text_color(theme.muted_foreground)
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(lucide_icon("funnel").size_3p5())
            .child(label);
        let body = match (&f.state, &f.part.error) {
            (Some((state, _)), _) => div()
                .px_4()
                .pb_2()
                .child(TextView::new(state).scrollable(false).selectable(true))
                .into_any_element(),
            (None, error) => div()
                .px_4()
                .pt_1()
                .pb_3()
                .text_xs()
                .text_color(theme.danger)
                .child(format!(
                    "Filter failed: {}",
                    error.as_deref().unwrap_or("no output")
                ))
                .into_any_element(),
        };
        div()
            .w_full()
            .border_t_1()
            .border_color(theme.border)
            .child(head)
            .child(body)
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

    /// Perf stats: thread load, and the focused message's parse and HTML
    /// layout / tile drawing times.
    fn perf_text(&self, cx: &App) -> Option<String> {
        if !perf::shown(cx) {
            return None;
        }
        let mut parts = Vec::new();
        if let Some(ms) = self.load_ms {
            parts.push(format!("thread {ms:.0} ms"));
        }
        let slot = self.messages.get(self.focused_index);
        if let Some(Some(Ok(loaded))) = slot.map(|s| &s.loaded) {
            parts.push(format!("parse {:.1} ms", loaded.parse_ms));
            if let Some(blitz) = loaded.blitz.as_ref().filter(|_| !loaded.show_text) {
                let s = blitz.read(cx).stats();
                if let Some(ms) = s.layout_ms {
                    parts.push(format!("layout {ms:.0} ms"));
                }
                if let Some(ms) = s.raster_ms {
                    parts.push(format!(
                        "tiles {} in {ms:.0} ms (record {:.1}) · {}/{} kept",
                        s.drawn, s.record_ms, s.kept, s.total
                    ));
                }
            }
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    /// The hovered link, while the HTML view it is in is still shown: one
    /// collapsed or switched to plain text under the pointer says nothing.
    fn shown_link(&self) -> Option<&str> {
        let (view, link) = self.hovered_link.as_ref()?;
        self.messages
            .iter()
            .filter(|m| m.expanded)
            .filter_map(|m| m.loaded.as_ref()?.as_ref().ok())
            .any(|l| !l.show_text && l.blitz.as_ref().is_some_and(|b| b.entity_id() == *view))
            .then_some(link.as_str())
    }

    fn render_status_bar(&self, cx: &Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let theme_button = crate::themes::status_button(
            "thread-theme",
            move |req, _, cx| {
                let _ = weak.update(cx, |_, cx| cx.emit(ThreadViewEvent::OpenContextMenu(req)));
            },
            cx,
        );
        let theme = cx.theme();
        let zoom_pct = AppZoom::percent(cx);
        let mark_count = self.marked.len();
        let mark_badge = if self.visual.is_some() {
            Some(format!("-- VISUAL -- {mark_count} marked (Esc ends range)"))
        } else if mark_count > 0 {
            Some(format!("{mark_count} marked (Esc clears)"))
        } else {
            None
        };
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_4()
            .px_3()
            .py_1()
            .bg(theme.secondary)
            .border_t_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .overflow_hidden()
                    .child(div().flex_shrink_0().child(format!(
                        "Message {}/{}",
                        self.focused_index + 1,
                        self.messages.len().max(1)
                    )))
                    .when_some(mark_badge, |el, badge| {
                        el.child("·").child(
                            div()
                                .flex_shrink_0()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.primary)
                                .child(badge),
                        )
                    })
                    // Like a browser, the hovered link takes the place of the rest.
                    .map(|el| match self.shown_link() {
                        Some(link) => el.child("·").child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(theme.link)
                                .child(link.to_string()),
                        ),
                        None => el.when_some(self.perf_text(cx), |el, text| {
                            el.child("·").child(div().min_w_0().truncate().child(text))
                        }),
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .flex_shrink_0()
                    .children(perf::meter_element(cx))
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
                                    window.dispatch_action(Box::new(keymap::ZoomReset), cx);
                                })
                                .child(format!("{zoom_pct}%")),
                        )
                    })
                    // Last, so it stays put when the zoom badge comes and goes.
                    .child(theme_button),
            )
    }
}

impl Render for ThreadView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.watch_inner_focus(window, cx);
        let bg = cx.theme().background;
        let fg = cx.theme().foreground;
        let view = cx.entity();

        let stack = div()
            .id("thread-view-focus-scope")
            .track_focus(&self.focus_handle)
            .key_context("ThreadView")
            .on_action(cx.listener(|this, _: &keymap::ThreadClose, window, cx| {
                if this.find_open || !this.find_query.is_empty() {
                    this.clear_find(window, cx);
                } else if this.visual.take().is_some() {
                    cx.notify();
                } else if !this.marked.is_empty() {
                    this.marked.clear();
                    cx.notify();
                } else {
                    cx.emit(ThreadViewEvent::Close);
                }
            }))
            .on_action(cx.listener(|this, _: &keymap::ThreadAttachments, _, cx| {
                this.open_attachments_modal(cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ThreadToggleMark, _, cx| {
                let ix = this.focused_index;
                this.toggle_mark_at(ix, true, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ThreadMarkAll, _, cx| {
                this.toggle_mark_all(cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ThreadVisual, _, cx| {
                this.toggle_visual(cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ThreadFind, window, cx| {
                this.open_find(window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &keymap::ThreadScrollDown, window, cx| {
                    this.scroll_by_px(72.0, window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &keymap::ThreadScrollUp, window, cx| {
                this.scroll_by_px(-72.0, window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &keymap::ThreadHalfPageDown, window, cx| {
                    this.scroll_by_viewport_fraction(0.5, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &keymap::ThreadHalfPageUp, window, cx| {
                    this.scroll_by_viewport_fraction(-0.5, window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &keymap::ThreadPageDown, window, cx| {
                this.scroll_by_viewport_fraction(0.85, window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ThreadPageUp, window, cx| {
                this.scroll_by_viewport_fraction(-0.85, window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ThreadTop, _, cx| {
                this.scroll_to_top(cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ThreadBottom, _, cx| {
                this.scroll_to_bottom(cx);
            }))
            .on_action(
                cx.listener(|this, _: &keymap::ThreadNextMessage, window, cx| {
                    if !this.find_query.is_empty() {
                        this.step_find_match(1, window, cx);
                    } else {
                        this.move_focus(1, cx);
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &keymap::ThreadPrevMessage, window, cx| {
                    if !this.find_query.is_empty() {
                        this.step_find_match(-1, window, cx);
                    } else {
                        this.move_focus(-1, cx);
                    }
                }),
            )
            .on_action(cx.listener(|this, _: &keymap::ThreadNextUnread, _, cx| {
                this.jump_unread(true, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ThreadPrevUnread, _, cx| {
                this.jump_unread(false, cx);
            }))
            .on_action(
                cx.listener(|this, _: &keymap::ThreadToggleMessage, window, cx| {
                    let ix = this.focused_index;
                    this.toggle_message(ix, window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &keymap::ThreadToggleAll, window, cx| {
                    this.toggle_expand_all(window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &keymap::ThreadRemoteImages, _, cx| {
                this.toggle_remote_images(cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ThreadDecrypt, _, cx| {
                this.decrypt_focused(cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ThreadToggleHtml, _, cx| {
                let ix = this.focused_index;
                this.toggle_message_renderer(ix, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ThreadToggleHeaders, _, cx| {
                let ix = this.focused_index;
                this.toggle_headers_at(ix, cx);
            }))
            .on_action(
                cx.listener(|this, _: &keymap::ThreadToggleRecipients, _, cx| {
                    let ix = this.focused_index;
                    this.toggle_recipients_at(ix, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &keymap::ThreadArchive, _, cx| {
                this.toggle_archive_thread(cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ThreadSpam, _, cx| this.spam_thread(cx)))
            .on_action(cx.listener(|this, _: &keymap::ThreadDelete, _, cx| this.delete_thread(cx)))
            .on_action(cx.listener(|this, _: &keymap::ThreadToggleUnread, _, cx| {
                this.toggle_unread_targets(cx)
            }))
            .on_action(
                cx.listener(|this, _: &keymap::ThreadToggleFlag, _, cx| {
                    this.toggle_flag_targets(cx)
                }),
            )
            .on_action(cx.listener(|this, _: &keymap::ThreadEditTags, _, cx| {
                this.edit_tags_on_target_messages(cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ThreadSender, _, cx| {
                if let Some(slot) = this.messages.get(this.focused_index)
                    && let Some(q) = from_sender_query(&slot.meta.from)
                {
                    cx.emit(ThreadViewEvent::OpenSearchNewTab(q));
                }
            }))
            .on_action(cx.listener(|this, _: &keymap::ThreadReply, _, cx| {
                this.reply_focused(false, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ThreadReplyAll, _, cx| {
                this.reply_focused(true, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ThreadForward, _, cx| {
                this.forward_focused(false, cx);
            }))
            .on_action(
                cx.listener(|this, _: &keymap::ThreadForwardAttached, _, cx| {
                    this.forward_focused(true, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &keymap::ThreadEditDraft, _, cx| {
                this.edit_focused_draft(cx);
            }))
            .on_action(cx.listener(|_this, _: &keymap::ThreadNextThread, _, cx| {
                cx.emit(ThreadViewEvent::StepThread(1));
            }))
            .on_action(cx.listener(|_this, _: &keymap::ThreadPrevThread, _, cx| {
                cx.emit(ThreadViewEvent::StepThread(-1));
            }))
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
            .child({
                let viewport = self.list_state.clone();
                wheel::overlay(
                    move || f32::from(viewport.viewport_bounds().size.height),
                    self.apply_scroll(cx),
                    self.smooth.clone(),
                    AppConfig::global(cx).scroll_speed,
                    AppZoom::factor(cx),
                )
            })
            .child(
                div().absolute().inset_0().child(
                    Scrollbar::vertical(&self.list_state)
                        .id("thread-messages-scrollbar")
                        .viewport_from_layout(),
                ),
            );

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(bg)
            .text_color(fg)
            .child(self.render_header(window, cx))
            .when(self.find_open || !self.find_query.is_empty(), |el| {
                el.child(self.render_find_bar(cx))
            })
            .child(stack)
            .child(self.render_status_bar(cx))
    }
}

/// Escape text for safe inclusion in TextView HTML.
fn escape_html(s: &str) -> String {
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

/// Estimate the vertical offset (in logical GPUI pixels from the top of the
/// message card) of byte offset `match_start` inside a `text_sm()` plain-text
/// body that starts `body_top` px below the card top, accounting for hard
/// newlines and soft line wrapping.
fn estimate_plain_text_match_y(
    text: &str,
    match_start: usize,
    viewport_w_px: f32,
    rem_px: f32,
    body_top: f32,
) -> f32 {
    let rem = rem_px.max(8.0);
    // Body top + its top padding (1rem).
    let header_and_pad = body_top + rem;
    // GPUI `text_sm()` uses `1.25rem` line-height and ~`0.52rem` average glyph advance.
    let line_h = 1.25 * rem;
    let usable_w = (viewport_w_px - 5.0 * rem).max(200.0);
    let chars_per_line = (usable_w / (0.52 * rem)).max(24.0);

    let prefix = &text[..match_start.min(text.len())];
    let mut lines = prefix.split('\n').peekable();
    let mut visual_lines = 0usize;
    while let Some(line) = lines.next() {
        let char_count = line.chars().count();
        if lines.peek().is_some() {
            // Complete line before a newline.
            visual_lines += ((char_count as f32 / chars_per_line).ceil() as usize).max(1);
        } else {
            // Partial line up to the match itself.
            visual_lines += (char_count as f32 / chars_per_line).floor() as usize;
        }
    }

    header_and_pad + (visual_lines as f32) * line_h
}

#[cfg(test)]
mod maildir_tests {
    use super::same_maildir_file;
    use std::path::Path;

    #[::core::prelude::v1::test]
    fn a_flag_rename_is_the_same_file() {
        let p = |s: &str| Path::new(s).to_path_buf();
        // Reading it: new/ -> cur/, Seen flag added.
        assert!(same_maildir_file(
            &p("/m/INBOX/new/1734.M1P2.host"),
            &p("/m/INBOX/cur/1734.M1P2.host:2,S")
        ));
        // Flagging it.
        assert!(same_maildir_file(
            &p("/m/INBOX/cur/1734.M1P2.host:2,S"),
            &p("/m/INBOX/cur/1734.M1P2.host:2,FS")
        ));
        // Another folder or another file is not.
        assert!(!same_maildir_file(
            &p("/m/INBOX/cur/1734.M1P2.host:2,S"),
            &p("/m/Archive/cur/1734.M1P2.host:2,S")
        ));
        assert!(!same_maildir_file(
            &p("/m/INBOX/cur/1734.M1P2.host:2,S"),
            &p("/m/INBOX/cur/1999.M5P6.host:2,S")
        ));
        // Outside a maildir only the same path is.
        assert!(!same_maildir_file(&p("/tmp/a.eml"), &p("/tmp/a.eml:2,S")));
    }
}
