//! Attaching files and the attachments strip.

use crate::attachment_label::render_attachment_name;
use crate::icons::lucide_icon;
use crate::mail::attachments;
use crate::mail::compose::{self};
use gpui_kit::component::Theme;
use std::path::PathBuf;

use super::*;

impl ComposeView {
    pub(super) fn attach_files(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn render_attachments_strip(
        &self,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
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
                    .child(render_attachment_name(name)),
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
}
