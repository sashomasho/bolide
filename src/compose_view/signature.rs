//! Choosing the From identity and keeping its signature in the body.

use crate::config::AppConfig;
use crate::mail::compose::{self};

use super::*;

impl ComposeView {
    pub(super) fn select_identity(
        &mut self,
        identity: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn sig_shown(&self, cx: &App) -> bool {
        let block = self.sig_for_from(&self.draft.from, cx);
        compose::signature_present(&self.draft.body, &block)
    }

    pub(super) fn swap_sig_for_from(
        &mut self,
        from: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn toggle_signature(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
}
