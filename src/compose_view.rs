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

use crate::config::AppConfig;
use crate::mail::autosave::{self};
use crate::mail::compose::{self, ComposeStart, Draft, SendResult};
use crate::{keymap, mail::addresses, mail::editor};
use gpui_kit::component::{
    ActiveTheme, Theme,
    input::{InputEvent, InputState, Textarea, TextareaState},
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

mod address_fields;
mod attachment_strip;
mod drafts;
mod header;
mod send;
mod signature;
mod toolbar;
use address_fields::{AddressField, AddressSugg};
use drafts::DraftContent;
use send::PendingConfirm;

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
    /// What `draft` held at load / last save / send, for dirty detection;
    /// `None` before loading and for a recovered autosave, which is unsaved.
    saved_content: Option<DraftContent<'static>>,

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

    /// Local crash/quit recovery state (see `crate::mail::autosave`).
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
            saved_content: None,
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
                            ComposeStart::Mailto { href } => compose::mailto_draft(href),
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
            self.focus_first_empty(window, cx);
        }
    }

    /// In a new message: `To`, or what a `mailto:` link left to fill in.
    fn focus_first_empty(&self, window: &mut Window, cx: &mut Context<Self>) {
        let filled = matches!(self.start, ComposeStart::Mailto { .. });
        if !filled || self.draft.to.is_empty() {
            self.focus_to(window, cx);
        } else if self.draft.subject.is_empty() {
            self.subject_input.update(cx, |s, cx| s.focus(window, cx));
        } else {
            self.focus_body(window, cx);
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.loaded && self.saved_content.as_ref() != Some(&DraftContent::of(&self.draft))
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

    pub fn tab_title_for(start: &ComposeStart, subject: &str) -> String {
        let s = subject.trim();
        if !s.is_empty() {
            return s.to_string();
        }
        match start {
            ComposeStart::New | ComposeStart::Mailto { .. } => "New message".to_string(),
            ComposeStart::Reply { all: true, .. } => "Reply all".to_string(),
            ComposeStart::Reply { all: false, .. } => "Reply".to_string(),
            ComposeStart::Forward { .. } => "Forward".to_string(),
            ComposeStart::Draft { .. } => "Draft".to_string(),
        }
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

    fn sync_draft_from_inputs(&mut self, cx: &App) {
        self.draft.from = self.from_input.read(cx).value().to_string();
        self.draft.to = self.to_input.read(cx).value().to_string();
        self.draft.cc = self.cc_input.read(cx).value().to_string();
        self.draft.bcc = self.bcc_input.read(cx).value().to_string();
        self.draft.subject = self.subject_input.read(cx).value().to_string();
        self.draft.body = self.body_input.read(cx).value().to_string();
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

    /// The view's key actions: send, save, attach, body, signature,
    /// external editor and Escape.
    fn on_compose_actions(el: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        el.on_action(cx.listener(|this, _: &keymap::ComposeSend, window, cx| {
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
    }

    /// The body editor, dimmed and read-only while sending or editing
    /// externally.
    fn render_body(&self) -> Div {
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
            )
    }
}

impl Render for ComposeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let root_focused = self.focus_handle.is_focused(window) && self.pending_confirm.is_none();
        let root = div()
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
            });
        Self::on_compose_actions(root, cx)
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
                el.child(self.render_headers(&theme, cx))
                    .child(self.render_body())
            })
            .child(self.render_toolbar(&theme, cx))
            .when_some(self.pending_confirm.as_ref(), |el, confirm| {
                el.child(self.render_confirm_modal(confirm, &theme, cx))
            })
    }
}
