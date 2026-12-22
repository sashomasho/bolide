//! The bottom toolbar: Send, the action buttons, and the status line.

use crate::icons::lucide_icon;

use super::*;

impl ComposeView {
    /// Send, Attach, Sig, Editor, Draft and Discard, then the status line.
    pub(super) fn render_toolbar(&self, theme: &Theme, cx: &mut Context<Self>) -> Div {
        let sig_active = self.loaded && self.sig_shown(cx);
        let (status_text, is_error) = self.status_text();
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
            .child(self.render_send_button(theme, cx))
            .child(Self::toolbar_icon_btn(
                "compose-btn-attach",
                "paperclip",
                "Attach",
                false,
                theme,
                cx.listener(|this, _, window, cx| {
                    this.attach_files(window, cx);
                }),
            ))
            .child(Self::toolbar_icon_btn(
                "compose-btn-sig",
                "signature",
                "Sig",
                sig_active,
                theme,
                cx.listener(|this, _, window, cx| {
                    this.toggle_signature(window, cx);
                }),
            ))
            .child(Self::toolbar_icon_btn(
                "compose-btn-ext",
                "terminal",
                "Editor",
                self.external_editing,
                theme,
                cx.listener(|this, _, window, cx| {
                    this.edit_externally(window, cx);
                }),
            ))
            .child(Self::toolbar_icon_btn(
                "compose-btn-save",
                "save",
                if self.saving { "Saving…" } else { "Draft" },
                false,
                theme,
                cx.listener(|this, _, window, cx| {
                    this.save_draft_now(window, cx);
                }),
            ))
            .child(Self::toolbar_icon_btn(
                "compose-btn-discard",
                "trash",
                "Discard",
                false,
                theme,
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
            )
    }

    /// The filled Send button, dimmed while sending or loading.
    fn render_send_button(&self, theme: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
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
            .child(if self.sending { "Sending…" } else { "Send" })
    }

    /// A toolbar button: icon and label, filled while `active`.
    fn toolbar_icon_btn(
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

    /// The status line, and whether it shows an error: what is in progress,
    /// else the last error, else what kind of message this is and the keys.
    fn status_text(&self) -> (String, bool) {
        if self.sending {
            return ("Sending… then saving a copy".to_string(), false);
        }
        if self.saving {
            return ("Saving draft…".to_string(), false);
        }
        if self.external_editing {
            return (
                "Editing in external editor: save and quit it to return".to_string(),
                false,
            );
        }
        if let Some(err) = &self.error {
            return (err.clone(), true);
        }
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
        (
            format!(
                "{prefix}Ctrl+Enter send · Ctrl+S save draft · Esc leaves field (a attach, S sig, E editor, q close)"
            ),
            false,
        )
    }
}
