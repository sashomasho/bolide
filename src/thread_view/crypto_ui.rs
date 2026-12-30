//! Signature checks, decryption, and the crypto banners and encrypted-message panel.

use crate::icons::lucide_icon;
use crate::keymap;
use crate::mail::crypto::{self, InlinePgp, SigLevel};
use crate::menu;
use gpui_kit::component::{ActiveTheme, Sizable, button::Button, tooltip::Tooltip};
use gpui_kit::prelude::FluentBuilder;
use std::path::PathBuf;

use super::*;

impl ThreadView {
    /// Check the signatures of message `id` in the background (notmuch and
    /// GnuPG): the banner above its body shows how it went.
    pub(super) fn run_verify(id: String, path: PathBuf, cx: &mut Context<Self>) {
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
    pub(super) fn start_decrypt(slot: &mut MessageSlot, cx: &mut Context<Self>) {
        // By its id, notmuch would decrypt another message, if any.
        if slot.decrypting || slot.attached {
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
    pub(super) fn decrypt_focused(&mut self, cx: &mut Context<Self>) {
        let ix = self.focused_index;
        let Some(slot) = self.messages.get_mut(ix) else {
            return;
        };
        if !matches!(&slot.loaded, Some(Ok(l)) if l.encrypted) {
            return;
        }
        if slot.attached {
            cx.emit(ThreadViewEvent::Toast(
                "Attached emails can't be decrypted here".into(),
                false,
            ));
            return;
        }
        Self::start_decrypt(slot, cx);
        self.list_state.remeasure_items(ix..ix + 1);
        cx.notify();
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
    pub(super) fn crypto_banners(ix: usize, loaded: &LoadedMessage, cx: &App) -> Vec<AnyElement> {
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
                SigCheck::NotInMailbox => Some((
                    "shield-alert",
                    theme.warning,
                    "Signature not checked: this email is only an attachment".to_string(),
                    false,
                    None,
                )),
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
    pub(super) fn render_encrypted_panel(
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
                None if slot.attached => {
                    "This email is encrypted. Attached emails can't be decrypted here.".to_string()
                }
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
                .when(!slot.attached, |el| {
                    el.child(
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
                })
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
}
