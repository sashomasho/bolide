//! Native GPUI compose / reply / forward editor tab (`ComposeView`).
//!
//! Keyboard workflow mirrors `notmuch-tauri`'s `Compose.tsx`:
//! - Header inputs (`From`, `To`, `Cc`, `Bcc`, `Subject`) and multi-line `Body` (`Textarea`)
//!   behave like ordinary text inputs; `Tab` / `Shift+Tab` move between header fields (and
//!   accept address autocomplete when open on `To` / `Cc` / `Bcc`).
//! - `Ctrl+Enter` sends (with confirmation modal) and `Ctrl+s` saves a draft from anywhere.
//! - `Esc` closes address suggestions or leaves the focused field into compose normal mode,
//!   where single keys work: `i` / `Enter` return to body, `a` attaches files, `S` toggles
//!   signature, `E` opens external `$EDITOR`, `q` closes (confirming if unsaved).

use crate::addresses;
use crate::attachments;
use crate::autosave::{self, AutosaveRecord};
use crate::compose::{self, ComposeStart, Draft, SendResult};
use crate::config::AppConfig;
use crate::editor;
use crate::icons::lucide_icon;
use crate::keymap;
use gpui_kit::component::{
    ActiveTheme, Sizable, Theme,
    input::{Input, InputEvent, InputState, Position, Textarea, TextareaState},
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::path::PathBuf;
use std::time::Duration;

/// How a `ComposeView` is initialized: freshly opened, or recovered from local autosave.
#[derive(Clone, Debug)]
pub enum ComposeInit {
    Fresh(ComposeStart),
    Recovered {
        key: String,
        draft: Box<Draft>,
        from: ComposeStart,
    },
}

/// Events emitted by `ComposeView` up to `AppView`.
pub enum ComposeEvent {
    /// Tab title changed (e.g. subject edited or draft loaded).
    TitleChanged(String),
    /// Message sent successfully; `AppView` should refresh DB, notify, and close this tab.
    Sent { result: SendResult },
    /// Draft saved to the Drafts folder; `AppView` should trigger a revision refresh.
    DraftSaved {
        folder: String,
        cleanup_error: Option<String>,
    },
    /// Informational status toast.
    Status(String),
    /// Confirmed close (either clean or user confirmed discarding unsaved edits).
    ConfirmedClose,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AddressField {
    To,
    Cc,
    Bcc,
}

#[derive(Clone, Debug)]
struct AddressSugg {
    field: AddressField,
    items: Vec<String>,
    selected: usize,
}

#[derive(Clone, Debug)]
enum PendingConfirm {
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

pub struct ComposeView {
    start: ComposeStart,
    focus_handle: FocusHandle,
    confirm_focus: FocusHandle,

    from_input: Entity<InputState>,
    to_input: Entity<InputState>,
    cc_input: Entity<InputState>,
    bcc_input: Entity<InputState>,
    subject_input: Entity<InputState>,
    body_input: Entity<TextareaState>,
    _input_subs: Vec<Subscription>,

    identities: Vec<String>,
    show_identity_picker: bool,
    unaddressed: bool,

    draft: Box<Draft>,
    loaded: bool,
    load_error: Option<String>,
    /// Snapshot of `draft` at load / last save / send, for dirty detection.
    initial_snapshot: String,

    /// Signature tracking (matches `notmuch-tauri` behavior).
    sig: String,
    tail: String,
    signs: bool,
    sig_off: bool,

    sugg: Option<AddressSugg>,
    sending: bool,
    saving: bool,
    external_editing: bool,
    error: Option<String>,
    pending_confirm: Option<PendingConfirm>,

    _load_task: Option<Task<()>>,
    _action_task: Option<Task<()>>,
    _editor_task: Option<Task<()>>,
    _attach_task: Option<Task<()>>,

    /// Local crash/quit recovery state (see `crate::autosave`).
    recovered: bool,
    autosave_key: String,
    autosave_written: bool,
    _autosave_task: Option<Task<()>>,
}

impl EventEmitter<ComposeEvent> for ComposeView {}

impl ComposeView {
    pub fn new(init: ComposeInit, window: &mut Window, cx: &mut Context<Self>) -> Self {
        addresses::warm_addresses();

        let (start, recovered_payload, autosave_key, autosave_written) = match init {
            ComposeInit::Fresh(s) => (s, None, autosave::new_key(), false),
            ComposeInit::Recovered { key, draft, from } => (from, Some(draft), key, true),
        };
        let recovered = recovered_payload.is_some();

        let focus_handle = cx.focus_handle();
        let confirm_focus = cx.focus_handle();

        let from_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("choose a From address"));
        let to_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Name <address>, address, …"));
        let cc_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Name <address>, address, …"));
        let bcc_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Name <address>, address, …"));
        let subject_input = cx.new(|cx| InputState::new(window, cx).placeholder("Subject"));
        let body_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .soft_wrap(true)
                .placeholder("Write your message…")
        });

        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(
            &from_input,
            window,
            |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let val = state.read(cx).value().to_string();
                    this.draft.from = val.clone();
                    this.error = None;
                    this.swap_sig_for_from(&val, window, cx);
                    this.schedule_autosave(cx);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    this.show_identity_picker = false;
                    this.focus_to(window, cx);
                }
                _ => {}
            },
        ));
        subs.push(cx.subscribe_in(
            &to_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                this.on_address_input_event(AddressField::To, state, event, window, cx);
            },
        ));
        subs.push(cx.subscribe_in(
            &cc_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                this.on_address_input_event(AddressField::Cc, state, event, window, cx);
            },
        ));
        subs.push(cx.subscribe_in(
            &bcc_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                this.on_address_input_event(AddressField::Bcc, state, event, window, cx);
            },
        ));
        subs.push(cx.subscribe_in(
            &subject_input,
            window,
            |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let val = state.read(cx).value().to_string();
                    this.draft.subject = val.clone();
                    cx.emit(ComposeEvent::TitleChanged(Self::tab_title_for(
                        &this.start,
                        &val,
                    )));
                    this.schedule_autosave(cx);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    this.focus_body(window, cx);
                }
                _ => {}
            },
        ));
        subs.push(cx.subscribe_in(
            &body_input,
            window,
            |this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.draft.body = state.read(cx).value().to_string();
                    this.schedule_autosave(cx);
                    cx.notify();
                }
            },
        ));

        let mut view = Self {
            start: start.clone(),
            focus_handle,
            confirm_focus,
            from_input,
            to_input,
            cc_input,
            bcc_input,
            subject_input,
            body_input,
            _input_subs: subs,
            identities: Vec::new(),
            show_identity_picker: false,
            unaddressed: false,
            draft: Box::new(Draft::default()),
            loaded: false,
            load_error: None,
            initial_snapshot: String::new(),
            sig: String::new(),
            tail: String::new(),
            signs: false,
            sig_off: false,
            sugg: None,
            sending: false,
            saving: false,
            external_editing: false,
            error: None,
            pending_confirm: None,
            _load_task: None,
            _action_task: None,
            _editor_task: None,
            _attach_task: None,
            recovered,
            autosave_key,
            autosave_written,
            _autosave_task: None,
        };

        let bg = cx.background_executor().clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let loaded = bg
                .spawn(async move {
                    let ids = compose::identities().unwrap_or_default();
                    let draft = if let Some(d) = recovered_payload {
                        Ok(d)
                    } else {
                        match &start {
                            ComposeStart::New => compose::new_draft(),
                            ComposeStart::Reply {
                                message_id, all, ..
                            } => compose::reply_draft(message_id, *all),
                            ComposeStart::Forward {
                                message_id,
                                attached,
                                ..
                            } => compose::forward_draft(message_id, *attached),
                            ComposeStart::Draft { message_id, .. } => {
                                compose::open_draft(message_id)
                            }
                        }
                        .map(Box::new)
                    };
                    (ids, draft)
                })
                .await;

            let _ = this.update_in(cx, |this, window, cx| {
                let (ids, res) = loaded;
                this.identities = ids;
                match res {
                    Ok(draft) => this.apply_loaded_draft(draft, window, cx),
                    Err(e) => {
                        this.load_error = Some(e);
                        cx.notify();
                    }
                }
            });
        });
        view._load_task = Some(task);
        view
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_confirm.is_some() {
            window.focus(&self.confirm_focus, cx);
        } else if !self.loaded {
            window.focus(&self.focus_handle, cx);
        } else if self.unaddressed && self.draft.from.trim().is_empty() {
            self.from_input.update(cx, |s, cx| s.focus(window, cx));
        } else if matches!(
            self.start,
            ComposeStart::Reply { .. } | ComposeStart::Draft { .. }
        ) {
            self.body_input.update(cx, |s, cx| s.focus(window, cx));
        } else {
            self.to_input.update(cx, |s, cx| s.focus(window, cx));
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.loaded && draft_snapshot(&self.draft) != self.initial_snapshot
    }

    pub fn is_busy(&self) -> bool {
        self.sending || self.saving || self.external_editing
    }

    /// Ask to close this tab: closes immediately when clean, or pops a discard confirm modal.
    pub fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sending {
            self.error = Some("Wait for sending to finish before closing".to_string());
            cx.notify();
            return;
        }
        if self.external_editing {
            self.error = Some("The text is open in the external editor: quit it first".to_string());
            cx.notify();
            return;
        }
        if !self.is_dirty() {
            self.clear_autosave(cx);
            cx.emit(ComposeEvent::ConfirmedClose);
            return;
        }
        self.pending_confirm = Some(PendingConfirm::Discard {
            has_saved_draft: self.draft.draft_id.is_some(),
        });
        window.focus(&self.confirm_focus, cx);
        cx.notify();
    }

    /// Synchronously flush unsent changes to the local autosave folder (called right
    /// before app quit / window close so even keystrokes in the last second are kept).
    pub fn flush_autosave_sync(&mut self, cx: &App) {
        if !self.loaded {
            return;
        }
        self.sync_draft_from_inputs(cx);
        if !self.is_dirty() {
            return;
        }
        let rec = AutosaveRecord {
            start: self.start.clone(),
            draft: self.draft.clone(),
        };
        if let Err(err) = autosave::write(&self.autosave_key, &rec) {
            eprintln!("autosave flush failed: {err}");
        } else {
            self.autosave_written = true;
        }
    }

    fn schedule_autosave(&mut self, cx: &mut Context<Self>) {
        if !self.loaded {
            return;
        }
        if !self.is_dirty() {
            self.clear_autosave(cx);
            return;
        }
        let key = self.autosave_key.clone();
        let rec = AutosaveRecord {
            start: self.start.clone(),
            draft: self.draft.clone(),
        };
        let bg = cx.background_executor().clone();
        self._autosave_task = Some(cx.spawn(async move |this, cx| {
            bg.timer(Duration::from_millis(1500)).await;
            let res = bg.spawn(async move { autosave::write(&key, &rec) }).await;
            let _ = this.update(cx, |this, cx| match res {
                Ok(()) => {
                    this.autosave_written = true;
                }
                Err(err) => {
                    cx.emit(ComposeEvent::Status(format!("Autosave failed: {err}")));
                }
            });
        }));
    }

    fn clear_autosave(&mut self, cx: &mut Context<Self>) {
        self._autosave_task = None;
        if !self.autosave_written {
            return;
        }
        self.autosave_written = false;
        let key = self.autosave_key.clone();
        cx.background_executor()
            .spawn(async move {
                if let Err(err) = autosave::remove(&key) {
                    eprintln!("autosave remove failed: {err}");
                }
            })
            .detach();
    }

    pub fn tab_title_for(start: &ComposeStart, subject: &str) -> String {
        let s = subject.trim();
        if !s.is_empty() {
            return s.to_string();
        }
        match start {
            ComposeStart::New => "New message".to_string(),
            ComposeStart::Reply { all: true, .. } => "Reply all".to_string(),
            ComposeStart::Reply { all: false, .. } => "Reply".to_string(),
            ComposeStart::Forward { .. } => "Forward".to_string(),
            ComposeStart::Draft { .. } => "Draft".to_string(),
        }
    }

    fn apply_loaded_draft(
        &mut self,
        mut draft: Box<Draft>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let compose_cfg = AppConfig::global(cx).compose.clone();
        if !self.recovered && !matches!(self.start, ComposeStart::Draft { .. }) {
            self.tail = compose::quoted_part(&draft.body);
            self.signs = true;
            if compose_cfg.signature_on {
                let block =
                    compose::signature_block(&compose::signature_for(&draft.from, &compose_cfg));
                if !block.is_empty() {
                    draft.body = compose::add_signature(&draft.body, &block);
                    self.sig = block;
                }
            } else {
                self.sig_off = true;
            }
        }

        self.unaddressed = matches!(
            self.start,
            ComposeStart::Reply { .. } | ComposeStart::Forward { .. }
        ) && draft.from.trim().is_empty();
        if self.unaddressed {
            self.from_input.update(cx, |s, cx| {
                s.set_placeholder(
                    "choose an address (not addressed to you directly)",
                    window,
                    cx,
                );
            });
            if self.identities.len() > 1 {
                self.show_identity_picker = true;
            }
        }

        self.from_input
            .update(cx, |s, cx| s.set_value(draft.from.clone(), window, cx));
        self.to_input
            .update(cx, |s, cx| s.set_value(draft.to.clone(), window, cx));
        self.cc_input
            .update(cx, |s, cx| s.set_value(draft.cc.clone(), window, cx));
        self.bcc_input
            .update(cx, |s, cx| s.set_value(draft.bcc.clone(), window, cx));
        self.subject_input
            .update(cx, |s, cx| s.set_value(draft.subject.clone(), window, cx));
        self.body_input
            .update(cx, |s, cx| s.set_value(draft.body.clone(), window, cx));

        // Recovered unsent messages start dirty so closing asks before discarding.
        self.initial_snapshot = if self.recovered {
            String::new()
        } else {
            draft_snapshot(&draft)
        };
        let title = Self::tab_title_for(&self.start, &draft.subject);
        self.draft = draft;
        self.loaded = true;
        cx.emit(ComposeEvent::TitleChanged(title));

        if self.recovered {
            self.body_input.update(cx, |s, cx| s.focus(window, cx));
        } else if self.unaddressed {
            self.from_input.update(cx, |s, cx| s.focus(window, cx));
        } else if matches!(self.start, ComposeStart::Reply { .. }) {
            self.body_input.update(cx, |s, cx| {
                s.set_cursor_position(Position::new(0, 0), window, cx);
            });
        } else if matches!(self.start, ComposeStart::Draft { .. }) {
            self.body_input.update(cx, |s, cx| s.focus(window, cx));
        } else {
            self.to_input.update(cx, |s, cx| s.focus(window, cx));
        }
        cx.notify();
    }

    fn on_address_input_event(
        &mut self,
        field: AddressField,
        state: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                let (val, cursor) = {
                    let s = state.read(cx);
                    (s.value().to_string(), s.cursor())
                };
                match field {
                    AddressField::To => self.draft.to = val.clone(),
                    AddressField::Cc => self.draft.cc = val.clone(),
                    AddressField::Bcc => self.draft.bcc = val.clone(),
                }
                self.error = None;
                let (_, _, query) = addresses::active_address_token(&val, cursor);
                if query.chars().count() >= 2 {
                    let items = addresses::complete_address(&query, 8);
                    self.sugg = if items.is_empty() {
                        None
                    } else {
                        Some(AddressSugg {
                            field,
                            items,
                            selected: 0,
                        })
                    };
                } else if self.sugg.as_ref().is_some_and(|s| s.field == field) {
                    self.sugg = None;
                }
                self.schedule_autosave(cx);
                cx.notify();
            }
            InputEvent::PressEnter { .. } => {
                if let Some(item) = self
                    .sugg
                    .as_ref()
                    .filter(|s| s.field == field)
                    .and_then(|s| s.items.get(s.selected))
                    .cloned()
                {
                    self.accept_address(field, &item, window, cx);
                } else {
                    self.focus_next_header_field(window, cx);
                }
            }
            InputEvent::Blur => {
                if self.sugg.as_ref().is_some_and(|s| s.field == field) {
                    self.sugg = None;
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    fn input_for_address_field(&self, field: AddressField) -> &Entity<InputState> {
        match field {
            AddressField::To => &self.to_input,
            AddressField::Cc => &self.cc_input,
            AddressField::Bcc => &self.bcc_input,
        }
    }

    fn accept_address(
        &mut self,
        field: AddressField,
        chosen: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = self.input_for_address_field(field).clone();
        let (val, cursor) = {
            let s = input.read(cx);
            (s.value().to_string(), s.cursor())
        };
        let (next, new_cursor_byte) = addresses::accept_address_completion(&val, cursor, chosen);
        let col = next[..new_cursor_byte.min(next.len())]
            .encode_utf16()
            .count() as u32;
        input.update(cx, |s, cx| {
            s.set_value(next.clone(), window, cx);
            s.set_cursor_position(Position::new(0, col), window, cx);
        });
        match field {
            AddressField::To => self.draft.to = next,
            AddressField::Cc => self.draft.cc = next,
            AddressField::Bcc => self.draft.bcc = next,
        }
        self.sugg = None;
        self.schedule_autosave(cx);
        cx.notify();
    }

    fn focus_to(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.to_input.update(cx, |s, cx| s.focus(window, cx));
    }

    fn focus_body(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.body_input.update(cx, |s, cx| s.focus(window, cx));
    }

    fn focus_next_header_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sugg = None;
        if self.from_input.read(cx).focus_handle(cx).is_focused(window) {
            self.to_input.update(cx, |s, cx| s.focus(window, cx));
        } else if self.to_input.read(cx).focus_handle(cx).is_focused(window) {
            self.cc_input.update(cx, |s, cx| s.focus(window, cx));
        } else if self.cc_input.read(cx).focus_handle(cx).is_focused(window) {
            self.bcc_input.update(cx, |s, cx| s.focus(window, cx));
        } else if self.bcc_input.read(cx).focus_handle(cx).is_focused(window) {
            self.subject_input.update(cx, |s, cx| s.focus(window, cx));
        } else if self
            .subject_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            self.body_input.update(cx, |s, cx| s.focus(window, cx));
        }
        cx.notify();
    }

    fn focus_prev_header_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sugg = None;
        if self.to_input.read(cx).focus_handle(cx).is_focused(window) {
            self.from_input.update(cx, |s, cx| s.focus(window, cx));
        } else if self.cc_input.read(cx).focus_handle(cx).is_focused(window) {
            self.to_input.update(cx, |s, cx| s.focus(window, cx));
        } else if self.bcc_input.read(cx).focus_handle(cx).is_focused(window) {
            self.cc_input.update(cx, |s, cx| s.focus(window, cx));
        } else if self
            .subject_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            self.bcc_input.update(cx, |s, cx| s.focus(window, cx));
        }
        cx.notify();
    }

    fn select_identity(&mut self, identity: String, window: &mut Window, cx: &mut Context<Self>) {
        self.from_input
            .update(cx, |s, cx| s.set_value(identity.clone(), window, cx));
        self.draft.from = identity.clone();
        self.show_identity_picker = false;
        self.error = None;
        self.swap_sig_for_from(&identity, window, cx);
        if self.draft.to.trim().is_empty() {
            self.focus_to(window, cx);
        } else {
            self.focus_body(window, cx);
        }
        self.schedule_autosave(cx);
        cx.notify();
    }

    fn sig_for_from(&self, from: &str, cx: &App) -> String {
        let cfg = &AppConfig::global(cx).compose;
        compose::signature_block(&compose::signature_for(from, cfg))
    }

    fn sig_shown(&self, cx: &App) -> bool {
        let block = self.sig_for_from(&self.draft.from, cx);
        compose::signature_present(&self.draft.body, &block)
    }

    fn swap_sig_for_from(&mut self, from: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.signs || self.sig_off {
            return;
        }
        let cfg = &AppConfig::global(cx).compose;
        let addr = compose::address_of(from);
        let known = self
            .identities
            .iter()
            .any(|id| compose::address_of(id) == addr)
            || cfg.signatures.contains_key(&addr);
        if !known {
            return;
        }
        let next = self.sig_for_from(from, cx);
        let old = self.sig.clone();
        self.replace_sig(&old, &next, window, cx);
    }

    fn replace_sig(
        &mut self,
        old: &str,
        next: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let (cur, old_pos) = {
            let s = self.body_input.read(cx);
            (s.value().to_string(), s.cursor_position())
        };
        let Some(swapped) = compose::swap_signature(&cur, old, next, &self.tail) else {
            return false;
        };
        if swapped == cur {
            self.sig = next.to_string();
            return true;
        }
        self.body_input.update(cx, |s, cx| {
            s.set_value(swapped.clone(), window, cx);
            s.set_cursor_position(old_pos, window, cx);
        });
        self.draft.body = swapped;
        self.sig = next.to_string();
        self.schedule_autosave(cx);
        true
    }

    fn toggle_signature(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.loaded || self.sending || self.external_editing {
            return;
        }
        let block = self.sig_for_from(&self.draft.from, cx);
        if block.is_empty() {
            let msg = if self.draft.from.trim().is_empty() {
                "Choose a From address first".to_string()
            } else {
                format!(
                    "No signature configured for {} ([compose] signature)",
                    compose::address_of(&self.draft.from)
                )
            };
            cx.emit(ComposeEvent::Status(msg));
            return;
        }
        if self.sig_shown(cx) {
            if !self.replace_sig(&block, "", window, cx) {
                cx.emit(ComposeEvent::Status(
                    "The signature was edited: remove it by hand".to_string(),
                ));
                return;
            }
            self.sig_off = true;
        } else {
            self.replace_sig("", &block, window, cx);
            self.sig_off = false;
            self.signs = true;
        }
        self.focus_body(window, cx);
        cx.notify();
    }

    fn sync_draft_from_inputs(&mut self, cx: &App) {
        self.draft.from = self.from_input.read(cx).value().to_string();
        self.draft.to = self.to_input.read(cx).value().to_string();
        self.draft.cc = self.cc_input.read(cx).value().to_string();
        self.draft.bcc = self.bcc_input.read(cx).value().to_string();
        self.draft.subject = self.subject_input.read(cx).value().to_string();
        self.draft.body = self.body_input.read(cx).value().to_string();
    }

    fn request_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                        this.initial_snapshot = draft_snapshot(&sent_draft);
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

    fn save_draft_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            self.error = Some("Choose a From address to save a draft".to_string());
            self.show_identity_picker = self.identities.len() > 1;
            self.from_input.update(cx, |s, cx| s.focus(window, cx));
            cx.notify();
            return;
        }
        let compose_cfg = AppConfig::global(cx).compose.clone();
        let snapshot_before = draft_snapshot(&self.draft);
        let to_save = self.draft.clone();
        self.saving = true;
        self.error = None;
        cx.notify();

        let bg = cx.background_executor().clone();
        self._action_task = Some(cx.spawn_in(window, async move |this, cx| {
            let res = bg
                .spawn(async move { compose::save_draft(&to_save, &compose_cfg) })
                .await;
            let _ = this.update_in(cx, |this, _window, cx| {
                this.saving = false;
                match res {
                    Ok(saved) => {
                        this.draft.draft_id = Some(saved.id);
                        this.initial_snapshot = snapshot_before;
                        this.recovered = false;
                        this.schedule_autosave(cx);
                        cx.emit(ComposeEvent::DraftSaved {
                            folder: saved.folder,
                            cleanup_error: saved.cleanup_error,
                        });
                    }
                    Err(e) => {
                        this.error = Some(e);
                    }
                }
                cx.notify();
            });
        }));
    }

    fn attach_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.loaded || self.sending {
            return;
        }
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach files".into()),
        });
        let bg = cx.background_executor().clone();
        self._attach_task = Some(cx.spawn_in(window, async move |this, cx| {
            let paths: Option<Vec<PathBuf>> = match rx.await {
                Ok(Ok(Some(paths))) if !paths.is_empty() => Some(paths),
                Ok(Ok(_)) => None,
                Ok(Err(e)) => {
                    let _ = this.update_in(cx, |this, _w, cx| {
                        this.error = Some(format!("File picker failed: {e}"));
                        cx.notify();
                    });
                    return;
                }
                Err(_) => return,
            };
            let Some(paths) = paths else {
                return;
            };
            let res = bg.spawn(async move { compose::local_files(&paths) }).await;
            let _ = this.update_in(cx, |this, _w, cx| {
                match res {
                    Ok(files) => {
                        this.draft.files.extend(files);
                        this.error = None;
                        this.schedule_autosave(cx);
                    }
                    Err(e) => this.error = Some(e),
                }
                cx.notify();
            });
        }));
    }

    fn edit_externally(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.loaded || self.sending || self.external_editing {
            return;
        }
        let current = self.body_input.read(cx).value().to_string();
        let configured_editor = AppConfig::global(cx).compose.editor.clone();
        self.external_editing = true;
        self.error = None;
        cx.notify();

        let bg = cx.background_executor().clone();
        self._editor_task = Some(cx.spawn_in(window, async move |this, cx| {
            let res = bg
                .spawn(
                    async move { editor::edit_externally(&current, configured_editor.as_deref()) },
                )
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.external_editing = false;
                match res {
                    Ok(updated) => {
                        if updated != this.draft.body {
                            this.body_input
                                .update(cx, |s, cx| s.set_value(updated.clone(), window, cx));
                            this.draft.body = updated;
                            this.schedule_autosave(cx);
                        }
                        this.focus_body(window, cx);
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

    fn handle_escape_in_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sugg.take().is_some() {
            cx.notify();
            return;
        }
        if self.show_identity_picker {
            self.show_identity_picker = false;
        }
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn render_header_row(&self, label: &str, content: AnyElement, theme: &Theme) -> Div {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_4()
            .py_1()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .w(rems(4.5))
                    .flex_shrink_0()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted_foreground)
                    .child(label.to_string()),
            )
            .child(div().flex_1().min_w_0().child(content))
    }

    fn render_address_row(
        &self,
        label: &str,
        field: AddressField,
        input: &Entity<InputState>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let active_sugg = self.sugg.as_ref().filter(|s| s.field == field);
        let input_el = div()
            .key_context("ComposeAddressField")
            .on_action(
                cx.listener(move |this, _: &keymap::CompleteAccept, window, cx| {
                    if let Some(item) = this
                        .sugg
                        .as_ref()
                        .filter(|s| s.field == field)
                        .and_then(|s| s.items.get(s.selected))
                        .cloned()
                    {
                        this.accept_address(field, &item, window, cx);
                    } else {
                        this.focus_next_header_field(window, cx);
                    }
                }),
            )
            .on_action(
                cx.listener(move |this, _: &keymap::CompleteNext, _window, cx| {
                    if let Some(s) = this.sugg.as_mut().filter(|s| s.field == field)
                        && !s.items.is_empty()
                    {
                        s.selected = (s.selected + 1) % s.items.len();
                        cx.notify();
                    }
                }),
            )
            .on_action(
                cx.listener(move |this, _: &keymap::CompletePrev, _window, cx| {
                    if let Some(s) = this.sugg.as_mut().filter(|s| s.field == field)
                        && !s.items.is_empty()
                    {
                        s.selected = (s.selected + s.items.len() - 1) % s.items.len();
                        cx.notify();
                    }
                }),
            )
            .on_action(
                cx.listener(|this, _: &keymap::ComposePrevField, window, cx| {
                    this.focus_prev_header_field(window, cx);
                }),
            )
            .flex()
            .flex_col()
            .child(
                Input::new(input)
                    .appearance(false)
                    .bordered(false)
                    .small()
                    .disabled(self.sending),
            )
            .when_some(active_sugg, |el, sugg| {
                let items = sugg.items.clone();
                let selected = sugg.selected;
                let last_ix = items.len().saturating_sub(1);
                el.child(
                    div()
                        .mt_1()
                        .rounded_md()
                        .bg(theme.popover)
                        .border_1()
                        .border_color(theme.border)
                        .flex()
                        .flex_col()
                        .children(items.into_iter().enumerate().map(|(ix, item)| {
                            let is_sel = ix == selected;
                            let item_click = item.clone();
                            div()
                                .id(("compose-sugg", ix))
                                .px_2()
                                .py_1()
                                .text_xs()
                                .cursor_pointer()
                                .when(ix == 0, |d| d.rounded_t(px(5.0)))
                                .when(ix == last_ix, |d| d.rounded_b(px(5.0)))
                                .when(is_sel, |d| {
                                    d.bg(theme.primary).text_color(theme.primary_foreground)
                                })
                                .when(!is_sel, |d| {
                                    d.text_color(theme.foreground)
                                        .hover(|s| s.bg(theme.secondary))
                                })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.accept_address(field, &item_click, window, cx);
                                    }),
                                )
                                .child(item)
                        })),
                )
            });

        self.render_header_row(label, input_el.into_any_element(), theme)
    }

    fn render_attachments_strip(&self, theme: &Theme, cx: &mut Context<Self>) -> Option<Div> {
        if self.draft.attachments.is_empty()
            && self.draft.messages.is_empty()
            && self.draft.files.is_empty()
        {
            return None;
        }
        let mut chips: Vec<AnyElement> = Vec::new();
        for a in &self.draft.attachments {
            let idx = a.index;
            let icon = attachments::attachment_icon(&a.mime, &a.name);
            chips.push(
                self.render_chip(
                    ("carried", idx),
                    icon,
                    &a.name,
                    a.size,
                    theme,
                    cx.listener(move |this, _, _w, cx| {
                        this.draft.attachments.retain(|x| x.index != idx);
                        this.schedule_autosave(cx);
                        cx.notify();
                    }),
                )
                .into_any_element(),
            );
        }
        for (ix, m) in self.draft.messages.iter().enumerate() {
            let id = m.id.clone();
            chips.push(
                self.render_chip(
                    ("msg", ix),
                    "mail",
                    &m.name,
                    m.size,
                    theme,
                    cx.listener(move |this, _, _w, cx| {
                        this.draft.messages.retain(|x| x.id != id);
                        this.schedule_autosave(cx);
                        cx.notify();
                    }),
                )
                .into_any_element(),
            );
        }
        for (ix, f) in self.draft.files.iter().enumerate() {
            let icon = attachments::attachment_icon(&f.mime, &f.name);
            chips.push(
                self.render_chip(
                    ("file", ix),
                    icon,
                    &f.name,
                    f.size,
                    theme,
                    cx.listener(move |this, _, _w, cx| {
                        if ix < this.draft.files.len() {
                            this.draft.files.remove(ix);
                            this.schedule_autosave(cx);
                            cx.notify();
                        }
                    }),
                )
                .into_any_element(),
            );
        }

        Some(
            self.render_header_row(
                "Attached",
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_1p5()
                    .py_0p5()
                    .children(chips)
                    .into_any_element(),
                theme,
            ),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_chip(
        &self,
        id: (&'static str, usize),
        icon_name: &'static str,
        name: &str,
        size: usize,
        theme: &Theme,
        on_remove: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap_1p5()
            .px_2()
            .py_0p5()
            .rounded_md()
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .text_xs()
            .max_w(rems(20.0))
            .child(
                lucide_icon(icon_name)
                    .size_3p5()
                    .flex_shrink_0()
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(theme.foreground)
                    .child(attachments::render_attachment_name(name)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(theme.muted_foreground)
                    .child(attachments::format_size(size)),
            )
            .child(
                div()
                    .id(("chip-rm", id.1))
                    .flex_shrink_0()
                    .p_0p5()
                    .rounded_sm()
                    .cursor_pointer()
                    .text_color(theme.muted_foreground)
                    .hover(|s| s.bg(theme.muted).text_color(theme.foreground))
                    .on_mouse_down(MouseButton::Left, on_remove)
                    .child(lucide_icon("x").size_3()),
            )
    }

    fn render_confirm_modal(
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

fn draft_snapshot(d: &Draft) -> String {
    let carried: Vec<usize> = d.attachments.iter().map(|a| a.index).collect();
    let msgs: Vec<&str> = d.messages.iter().map(|m| m.id.as_str()).collect();
    let files: Vec<&str> = d.files.iter().map(|f| f.path.as_str()).collect();
    format!(
        "{}\x1f{}\x1f{}\x1f{}\x1f{}\x1f{}\x1f{:?}\x1f{:?}\x1f{:?}",
        d.from, d.to, d.cc, d.bcc, d.subject, d.body, carried, msgs, files
    )
}

impl Render for ComposeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let root_focused = self.focus_handle.is_focused(window) && self.pending_confirm.is_none();
        let sig_active = self.loaded && self.sig_shown(cx);
        let from_missing = self.loaded && self.draft.from.trim().is_empty();

        let status_text = if self.sending {
            "Sending… then saving a copy".to_string()
        } else if self.saving {
            "Saving draft…".to_string()
        } else if self.external_editing {
            "Editing in external editor: save and quit it to return".to_string()
        } else if let Some(err) = &self.error {
            err.clone()
        } else {
            let mut prefix = String::new();
            if self.recovered {
                prefix.push_str("recovered · ");
            }
            match &self.start {
                ComposeStart::Reply { all: true, .. } => prefix.push_str("reply all · "),
                ComposeStart::Reply { all: false, .. } => prefix.push_str("reply · "),
                ComposeStart::Forward { attached: true, .. } => {
                    prefix.push_str("forward as attachment · ")
                }
                ComposeStart::Forward {
                    attached: false, ..
                } => prefix.push_str("forward · "),
                _ => {}
            }
            if self.draft.draft_id.is_some() {
                prefix.push_str("draft · ");
            }
            if self.is_dirty() {
                prefix.push_str("modified · ");
            }
            format!(
                "{prefix}Ctrl+Enter send · Ctrl+S save draft · Esc leaves field (a attach, S sig, E editor, q close)"
            )
        };
        let is_error =
            self.error.is_some() && !self.sending && !self.saving && !self.external_editing;

        let from_content = div()
            .key_context("ComposeHeaderField")
            .on_action(
                cx.listener(|this, _: &keymap::ComposeNextField, window, cx| {
                    this.focus_next_header_field(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &keymap::ComposePrevField, window, cx| {
                    this.focus_prev_header_field(window, cx);
                }),
            )
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .when(from_missing, |d| {
                                d.rounded_sm().border_1().border_color(theme.warning)
                            })
                            .child(
                                Input::new(&self.from_input)
                                    .appearance(false)
                                    .bordered(false)
                                    .small()
                                    .disabled(self.sending),
                            ),
                    )
                    .when(self.identities.len() > 1, |el| {
                        el.child(
                            div()
                                .id("compose-from-picker-toggle")
                                .px_2()
                                .py_0p5()
                                .rounded_sm()
                                .text_xs()
                                .cursor_pointer()
                                .bg(theme.background)
                                .border_1()
                                .border_color(theme.border)
                                .text_color(theme.muted_foreground)
                                .hover(|s| s.bg(theme.list_hover).text_color(theme.foreground))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _w, cx| {
                                        this.show_identity_picker = !this.show_identity_picker;
                                        cx.notify();
                                    }),
                                )
                                .child("Accounts ▾"),
                        )
                    }),
            )
            .when(
                self.show_identity_picker && !self.identities.is_empty(),
                |el| {
                    let cur = self.draft.from.trim().to_string();
                    el.child(div().flex().flex_row().flex_wrap().gap_1().pb_1().children(
                        self.identities.iter().cloned().enumerate().map(|(ix, id)| {
                            let selected = cur.eq_ignore_ascii_case(&id);
                            let id_click = id.clone();
                            div()
                                .id(("compose-id-pill", ix))
                                .px_2()
                                .py_0p5()
                                .rounded_md()
                                .text_xs()
                                .cursor_pointer()
                                .when(selected, |d| {
                                    d.bg(theme.primary).text_color(theme.primary_foreground)
                                })
                                .when(!selected, |d| {
                                    d.bg(theme.background)
                                        .border_1()
                                        .border_color(theme.border)
                                        .text_color(theme.foreground)
                                        .hover(|s| s.bg(theme.list_hover))
                                })
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.select_identity(id_click.clone(), window, cx);
                                    }),
                                )
                                .child(id)
                        }),
                    ))
                },
            );

        let subject_content = div()
            .key_context("ComposeHeaderField")
            .on_action(
                cx.listener(|this, _: &keymap::ComposeNextField, window, cx| {
                    this.focus_next_header_field(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &keymap::ComposePrevField, window, cx| {
                    this.focus_prev_header_field(window, cx);
                }),
            )
            .child(
                Input::new(&self.subject_input)
                    .appearance(false)
                    .bordered(false)
                    .small()
                    .disabled(self.sending),
            );

        div()
            .id("compose-view-root")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.foreground)
            .track_focus(&self.focus_handle)
            .key_context(if root_focused {
                "ComposeView ComposeNormal"
            } else {
                "ComposeView"
            })
            .on_action(cx.listener(|this, _: &keymap::ComposeSend, window, cx| {
                this.request_send(window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &keymap::ComposeSaveDraft, window, cx| {
                    this.save_draft_now(window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &keymap::ComposeAttach, window, cx| {
                this.attach_files(window, cx);
            }))
            .on_action(
                cx.listener(|this, _: &keymap::ComposeEditBody, window, cx| {
                    this.focus_body(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &keymap::ComposeToggleSignature, window, cx| {
                    this.toggle_signature(window, cx);
                }),
            )
            .on_action(
                cx.listener(|this, _: &keymap::ComposeExternalEditor, window, cx| {
                    this.edit_externally(window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &keymap::ComposeEscape, window, cx| {
                this.handle_escape_in_input(window, cx);
            }))
            .when_some(self.load_error.as_ref(), |el, err| {
                el.child(
                    div()
                        .flex_1()
                        .p_6()
                        .text_sm()
                        .text_color(theme.danger)
                        .child(format!("Could not prepare message: {err}")),
                )
            })
            .when(self.load_error.is_none() && !self.loaded, |el| {
                el.child(
                    div()
                        .flex_1()
                        .p_6()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("Preparing composer…"),
                )
            })
            .when(self.loaded, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_shrink_0()
                        .bg(theme.secondary)
                        .child(self.render_header_row(
                            "From",
                            from_content.into_any_element(),
                            &theme,
                        ))
                        .child(self.render_address_row(
                            "To",
                            AddressField::To,
                            &self.to_input,
                            &theme,
                            cx,
                        ))
                        .child(self.render_address_row(
                            "Cc",
                            AddressField::Cc,
                            &self.cc_input,
                            &theme,
                            cx,
                        ))
                        .child(self.render_address_row(
                            "Bcc",
                            AddressField::Bcc,
                            &self.bcc_input,
                            &theme,
                            cx,
                        ))
                        .child(self.render_header_row(
                            "Subject",
                            subject_content.into_any_element(),
                            &theme,
                        ))
                        .when_some(self.render_attachments_strip(&theme, cx), |hdr, strip| {
                            hdr.child(strip)
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .px_4()
                        .py_3()
                        .when(self.external_editing, |d| d.opacity(0.6))
                        .child(
                            Textarea::new(&self.body_input)
                                .h_full()
                                .appearance(false)
                                .bordered(false)
                                .readonly(self.sending || self.external_editing),
                        ),
                )
            })
            // Bottom action toolbar & status bar
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1p5()
                    .bg(theme.secondary)
                    .border_t_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .id("compose-btn-send")
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .bg(theme.primary)
                            .text_color(theme.primary_foreground)
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .cursor_pointer()
                            .when(self.sending || !self.loaded, |d| d.opacity(0.6))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.request_send(window, cx);
                                }),
                            )
                            .child(lucide_icon("send").size_3p5())
                            .child(if self.sending { "Sending…" } else { "Send" }),
                    )
                    .child(self.toolbar_icon_btn(
                        "compose-btn-attach",
                        "paperclip",
                        "Attach",
                        false,
                        &theme,
                        cx.listener(|this, _, window, cx| {
                            this.attach_files(window, cx);
                        }),
                    ))
                    .child(self.toolbar_icon_btn(
                        "compose-btn-sig",
                        "signature",
                        "Sig",
                        sig_active,
                        &theme,
                        cx.listener(|this, _, window, cx| {
                            this.toggle_signature(window, cx);
                        }),
                    ))
                    .child(self.toolbar_icon_btn(
                        "compose-btn-ext",
                        "terminal",
                        "Editor",
                        self.external_editing,
                        &theme,
                        cx.listener(|this, _, window, cx| {
                            this.edit_externally(window, cx);
                        }),
                    ))
                    .child(self.toolbar_icon_btn(
                        "compose-btn-save",
                        "save",
                        if self.saving { "Saving…" } else { "Draft" },
                        false,
                        &theme,
                        cx.listener(|this, _, window, cx| {
                            this.save_draft_now(window, cx);
                        }),
                    ))
                    .child(self.toolbar_icon_btn(
                        "compose-btn-discard",
                        "trash",
                        "Discard",
                        false,
                        &theme,
                        cx.listener(|this, _, window, cx| {
                            this.request_close(window, cx);
                        }),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pl_2()
                            .text_xs()
                            .truncate()
                            .text_color(if is_error {
                                theme.danger
                            } else {
                                theme.muted_foreground
                            })
                            .child(status_text),
                    ),
            )
            .when_some(self.pending_confirm.as_ref(), |el, confirm| {
                el.child(self.render_confirm_modal(confirm, &theme, cx))
            })
    }
}

impl ComposeView {
    fn toolbar_icon_btn(
        &self,
        id: &'static str,
        icon: &'static str,
        label: &'static str,
        active: bool,
        theme: &Theme,
        on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .rounded_md()
            .text_xs()
            .cursor_pointer()
            .when(active, |d| {
                d.bg(theme.primary).text_color(theme.primary_foreground)
            })
            .when(!active, |d| {
                d.text_color(theme.foreground)
                    .hover(|s| s.bg(theme.list_hover))
            })
            .on_mouse_down(MouseButton::Left, on_click)
            .child(lucide_icon(icon).size_3p5())
            .child(label)
    }
}
