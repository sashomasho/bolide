//! Draft autosave, saving drafts to notmuch, and loading a draft back into the editor.

use crate::autosave::{self, AutosaveRecord};
use crate::compose::{self, ComposeStart, Draft};
use crate::config::AppConfig;
use gpui_kit::component::input::Position;
use std::time::Duration;

use super::*;

pub(super) fn draft_snapshot(d: &Draft) -> String {
    let carried: Vec<usize> = d.attachments.iter().map(|a| a.index).collect();
    let msgs: Vec<&str> = d.messages.iter().map(|m| m.id.as_str()).collect();
    let files: Vec<&str> = d.files.iter().map(|f| f.path.as_str()).collect();
    format!(
        "{}\x1f{}\x1f{}\x1f{}\x1f{}\x1f{}\x1f{:?}\x1f{:?}\x1f{:?}",
        d.from, d.to, d.cc, d.bcc, d.subject, d.body, carried, msgs, files
    )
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
}
