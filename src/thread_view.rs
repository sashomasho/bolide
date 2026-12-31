//! Astroid-style multi-message thread view inside a single GPUI scroll container.
//!
//! GPUI patterns illustrated here:
//! - Lazy per-card mounting: collapsed messages are 100% pure GPUI (zero Blitz
//!   or Maildir I/O cost until expanded); collapsing drops GPU textures cleanly.
//! - Auto-height tiled `BlitzMailView` (`BlitzSizing::AutoHeight`) stacked
//!   alongside native GPUI `TextView` cards with no nested scrollbars.
//! - Scoped `key_context("ThreadView")` actions (`j`/`k`/`n`/`p`, `Enter`/`Space`,
//!   `e` expand/collapse all, `q`/`Esc` back to thread list).

use crate::blitz_view::BlitzMailView;
use crate::config::AppConfig;
use crate::event_card::EventEntry;
use crate::mail::attachments::{self, AttachmentMeta, AttachmentOp, list_attachments_from_file};
use crate::mail::compose::ComposeStart;
use crate::mail::crypto::{InlinePgp, Signatures};
use crate::mail::filters::FilteredPart;
use crate::mail::find::{MatchCache, Matches};
use crate::mail::message::{HeaderField, RichBody, SearchText};
use crate::mail::notmuch_db::{
    DbRevision, TagUpdate, ThreadDetail, ThreadMessageMeta, from_sender_query,
};
use crate::mail::recipients::Recipients;
use crate::menu::MenuRequest;
use crate::text_style::copy_selection;
use crate::zoom::AppZoom;
use crate::{dates, keymap, wheel};
use gpui_kit::base::input::Copy;
use gpui_kit::component::{
    ActiveTheme, Sizable,
    button::ButtonVariants as _,
    input::{InputEvent, InputState},
    scroll::Scrollbar,
    text::TextViewState,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::cell::{Cell, OnceCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

mod body;
mod crypto_ui;
mod find;
mod header;
mod loading;
mod menus;
mod message_card;
mod meta_panel;
mod selection;
mod status_bar;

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

impl ThreadViewEvent {
    /// Whether it acts on messages of the mailbox, by their id or by their
    /// place in a list. An email that is only an attachment is in neither.
    /// Every event is named, so that a new one has to choose.
    fn needs_mailbox(&self) -> bool {
        match self {
            Self::StepThread(_)
            | Self::MutateThreadTags { .. }
            | Self::MutateMessagesTags { .. }
            | Self::PromptMessagesTags { .. }
            | Self::OpenCompose(_) => true,
            Self::Close
            | Self::OpenSearchNewTab(_)
            | Self::OpenContextMenu(_)
            | Self::Toast(..)
            | Self::PreviewAttachments { .. }
            | Self::AttachmentAction { .. }
            | Self::OpenAttachmentMenu { .. }
            | Self::OpenAttachments { .. } => false,
        }
    }
}

/// A filtered part as shown: its output as selectable text (none if it failed).
struct FilteredView {
    part: FilteredPart,
    state: Option<(Entity<TextViewState>, Subscription)>,
}

/// The signature check of a loaded message (`crypto::verify_message`).
enum SigCheck {
    /// notmuch checks messages of the mailbox, by id; this is an attachment.
    NotInMailbox,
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
    _text_sub: Option<Subscription>,
    /// `text_state` is Markdown, not HTML as very long text first is: only
    /// there can find highlight matches.
    is_markdown: bool,
    /// The Markdown for very long text, while it is parsed for find.
    next_text: Option<(Entity<TextViewState>, Subscription)>,
    /// What `text_state` shows, to fold its long quotes and open them.
    rich_text: Option<RichBody>,
    /// The long quotes not folded, by number.
    open_quotes: HashSet<usize>,
    /// Those that are only open because find has matches in them.
    found_quotes: HashSet<usize>,
    /// `text_state` was converted from the HTML: there is no text part.
    text_converted: bool,
    /// What find searches in `rich_text`.
    search: OnceCell<SearchText>,
    /// Where the find query matches it.
    text_matches: MatchCache,
    /// The matches `text_state` highlights.
    highlighted: Option<find::Highlighted>,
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
    /// Has inline images to show under the text.
    has_inline_images: bool,
    /// Those images, once the text shows (see `request_inline_images`).
    inline_images: InlineThumbs,
    /// The small ones among them show too, not just how many there are.
    show_small_images: bool,
}

/// A message's inline images, handled like `Thumbs`.
enum InlineThumbs {
    Idle,
    Pending,
    Ready(attachments::InlineImages<Arc<RenderImage>>),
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
    /// Whether the text is what shows, not the HTML.
    fn shows_text(&self) -> bool {
        self.text_state.is_some() && !self.uses_blitz()
    }

    fn can_toggle(&self) -> bool {
        self.blitz.is_some() && self.text_state.is_some()
    }

    /// What find searches in the plain-text body.
    fn search(&self) -> Option<&SearchText> {
        let rich = self.rich_text.as_ref()?;
        Some(self.search.get_or_init(|| rich.search_text()))
    }

    /// Matches of the find `query` in it.
    fn find_in_text(&self, query: &str) -> Matches {
        let text = self.search().map_or("", |search| &search.text);
        self.text_matches.matches(text, &text_query(query))
    }

    /// The long quotes that show.
    fn shown_quotes(&self) -> HashSet<usize> {
        self.open_quotes
            .union(&self.found_quotes)
            .copied()
            .collect()
    }

    /// The long quote that `at`, a range of what find searches, is in.
    fn fold_of(&self, at: &std::ops::Range<usize>) -> Option<usize> {
        self.rich_text.as_ref()?.fold_at(self.search()?, at.start)
    }

    /// Whether the text, with quotes that can be folded, is what shows.
    fn has_folds(&self) -> bool {
        !self.uses_blitz() && self.rich_text.as_ref().is_some_and(|t| t.folds() > 0)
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

/// The find `query` for a plain-text body, which has ordinary spaces only.
fn text_query(query: &str) -> String {
    query.replace('\u{a0}', " ")
}

/// The gap above message `ix`'s card in the list, in px.
fn card_gap(ix: usize) -> f32 {
    if ix == 0 { 16.0 } else { 0.0 }
}

struct MessageSlot {
    meta: ThreadMessageMeta,
    /// Only an attachment of another message (see `ThreadView::attached_to`).
    attached: bool,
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
            attached: false,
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
    /// Scroll to a match in plain text once it is drawn.
    find_reveal: Option<find::Reveal>,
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
    /// The subject of the message this email is attached to, when it is not
    /// in the mailbox itself. It is read-only then: see `refuses`.
    attached_to: Option<String>,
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
    /// A read-only view of an email (`attached_thread`) that came attached to
    /// the message with subject `attached_to`. Its remote images stay blocked
    /// until asked for, whatever the setting: it may not be what it claims.
    pub fn attached(
        detail: ThreadDetail,
        attached_to: String,
        default_use_textview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let attached_to = Some(attached_to);
        Self::build(
            detail,
            attached_to,
            false,
            default_use_textview,
            false,
            window,
            cx,
        )
    }

    pub fn new(
        detail: ThreadDetail,
        allow_remote_images: bool,
        default_use_textview: bool,
        preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(
            detail,
            None,
            allow_remote_images,
            default_use_textview,
            preview,
            window,
            cx,
        )
    }

    /// Whether `event` can't be carried out as this email is only an
    /// attachment. The app asks before it handles any event.
    pub fn refuses(&self, event: &ThreadViewEvent) -> bool {
        self.attached_to.is_some() && event.needs_mailbox()
    }

    fn build(
        detail: ThreadDetail,
        attached_to: Option<String>,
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
                let mut slot = MessageSlot::new(meta, expanded);
                slot.attached = attached_to.is_some();
                slot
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
            attached_to,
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
            find_reveal: None,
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
            Self::request_inline_images(slot, cx);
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

    /// Show or hide the small inline images under a message's text.
    fn toggle_small_images(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(Some(Ok(loaded))) = self.messages.get_mut(index).map(|s| s.loaded.as_mut()) {
            let has_small = matches!(&loaded.inline_images,
                InlineThumbs::Ready(images) if !images.small.is_empty());
            if !loaded.shows_text() || !has_small {
                return;
            }
            loaded.show_small_images = !loaded.show_small_images;
            self.list_state.remeasure_items(index..index + 1);
            cx.notify();
        }
    }

    /// Fold or unfold long quote number `quote` of a plain-text message.
    fn toggle_quote(&mut self, index: usize, quote: usize, cx: &mut Context<Self>) {
        if let Some(Some(Ok(loaded))) = self.messages.get_mut(index).map(|s| s.loaded.as_mut()) {
            let found = loaded.found_quotes.remove(&quote);
            if !loaded.open_quotes.remove(&quote) && !found {
                loaded.open_quotes.insert(quote);
            }
            self.show_quotes(index, cx);
        }
    }

    /// Unfold all long quotes of a plain-text message, or fold them if none
    /// is folded.
    fn toggle_quotes(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(Some(Ok(loaded))) = self.messages.get_mut(index).map(|s| s.loaded.as_mut()) else {
            return;
        };
        if !loaded.has_folds() {
            return;
        }
        let folds = loaded.rich_text.as_ref().map_or(0, RichBody::folds);
        if loaded.shown_quotes().len() == folds {
            loaded.open_quotes.clear();
            loaded.found_quotes.clear();
        } else {
            loaded.open_quotes = (0..folds).collect();
        }
        self.show_quotes(index, cx);
    }

    /// Show a message's text again after its `shown_quotes` changed.
    fn show_quotes(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(Some(Ok(loaded))) = self.messages.get(index).map(|s| s.loaded.as_ref()) else {
            return;
        };
        if let (Some(rich), Some(state)) = (&loaded.rich_text, &loaded.text_state) {
            let open = Some(&loaded.shown_quotes());
            // In the format the state was made for.
            let text = if loaded.is_markdown {
                rich.markdown(open)
            } else {
                rich.html(open)
            };
            state.update(cx, |state, cx| state.set_text(&text, cx));
        }
        self.list_state.remeasure_items(index..index + 1);
        cx.notify();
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
            .on_action(cx.listener(|this, _: &keymap::ThreadToggleQuotes, _, cx| {
                let ix = this.focused_index;
                this.toggle_quotes(ix, cx);
            }))
            .on_action(
                cx.listener(|this, _: &keymap::ThreadToggleSmallImages, _, cx| {
                    let ix = this.focused_index;
                    this.toggle_small_images(ix, cx);
                }),
            )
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
                        .pt(px(card_gap(ix)))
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
            // Before the text view's own, but not for the find field's text.
            .capture_action(cx.listener(|this, _: &Copy, window, cx| {
                if !this
                    .find_input
                    .focus_handle(cx)
                    .contains_focused(window, cx)
                    && copy_selection(window, cx)
                {
                    cx.stop_propagation();
                }
            }))
            .flex_col()
            .size_full()
            .bg(bg)
            .text_color(fg)
            .child(self.render_header(window, cx))
            .children(self.render_attached_note(cx))
            .when(self.find_open || !self.find_query.is_empty(), |el| {
                el.child(self.render_find_bar(cx))
            })
            .child(stack)
            .child(self.render_status_bar(cx))
    }
}

#[cfg(test)]
mod tests;
