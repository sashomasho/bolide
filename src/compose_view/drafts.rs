//! Draft autosave, saving drafts to notmuch, and loading a draft back into the editor.

use crate::config::AppConfig;
use crate::mail::autosave::{self, AutosaveRecord};
use crate::mail::compose::{self, ComposeStart, Draft};
use gpui_kit::component::input::Position;
use std::borrow::Cow;
use std::time::Duration;

use super::*;

/// What the user can edit in a draft, to tell whether it changed since it
/// was loaded, saved or sent. Bookkeeping such as `draft_id` and the reply
/// headers is left out: saving sets `draft_id`, which isn't an edit.
///
/// [`DraftContent::of`] borrows the draft's text, so comparing the draft as
/// it is now costs no copy of the body; the stored copy is
/// [`DraftContent::into_owned`].
#[derive(Debug, PartialEq)]
pub(super) struct DraftContent<'a> {
    from: Cow<'a, str>,
    to: Cow<'a, str>,
    cc: Cow<'a, str>,
    bcc: Cow<'a, str>,
    subject: Cow<'a, str>,
    body: Cow<'a, str>,
    /// Indexes of the original message's attachments carried along.
    carried: Vec<usize>,
    /// Ids of the messages attached whole.
    messages: Vec<Cow<'a, str>>,
    /// Paths of the local files attached.
    files: Vec<Cow<'a, str>>,
}

impl<'a> DraftContent<'a> {
    pub(super) fn of(d: &'a Draft) -> Self {
        Self {
            from: Cow::Borrowed(&d.from),
            to: Cow::Borrowed(&d.to),
            cc: Cow::Borrowed(&d.cc),
            bcc: Cow::Borrowed(&d.bcc),
            subject: Cow::Borrowed(&d.subject),
            body: Cow::Borrowed(&d.body),
            carried: d.attachments.iter().map(|a| a.index).collect(),
            messages: d
                .messages
                .iter()
                .map(|m| Cow::Borrowed(m.id.as_str()))
                .collect(),
            files: d
                .files
                .iter()
                .map(|f| Cow::Borrowed(f.path.as_str()))
                .collect(),
        }
    }

    pub(super) fn into_owned(self) -> DraftContent<'static> {
        let own = |c: Cow<'a, str>| Cow::Owned(c.into_owned());
        DraftContent {
            from: own(self.from),
            to: own(self.to),
            cc: own(self.cc),
            bcc: own(self.bcc),
            subject: own(self.subject),
            body: own(self.body),
            carried: self.carried,
            messages: self.messages.into_iter().map(own).collect(),
            files: self.files.into_iter().map(own).collect(),
        }
    }
}

impl ComposeView {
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

    pub(super) fn schedule_autosave(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn clear_autosave(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn apply_loaded_draft(
        &mut self,
        mut draft: Box<Draft>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let compose_cfg = AppConfig::global(cx).compose.clone();
        if !self.recovered && !matches!(self.start, ComposeStart::Draft { .. }) {
            // The text of a `mailto:` link goes above the signature, a quote below.
            let text = if matches!(self.start, ComposeStart::Mailto { .. }) {
                std::mem::take(&mut draft.body)
            } else {
                String::new()
            };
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
            draft.body.insert_str(0, &text);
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
        self.saved_content = (!self.recovered).then(|| DraftContent::of(&draft).into_owned());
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
            self.focus_first_empty(window, cx);
        }
        cx.notify();
    }

    pub(super) fn save_draft_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        let content_before = DraftContent::of(&self.draft).into_owned();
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
                        this.saved_content = Some(content_before);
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn draft_content_sees_edits_but_not_bookkeeping() {
        let mut draft = Draft {
            to: "a@example.org".into(),
            body: "Hello".into(),
            ..Draft::default()
        };
        let saved = DraftContent::of(&draft).into_owned();
        assert_eq!(saved, DraftContent::of(&draft));

        // Saving sets the draft id: not an edit.
        draft.draft_id = Some("id@example.org".into());
        assert_eq!(saved, DraftContent::of(&draft));

        // Text moving between fields is an edit, not the same content.
        draft.to = "a@example.".into();
        draft.cc = "org".into();
        assert_ne!(saved, DraftContent::of(&draft));
    }
}
