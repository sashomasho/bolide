use gpui_kit::{
    App, AppContext, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable,
    FontWeight, InteractiveElement, IntoElement, ParentElement, Render, Styled, Window,
    base::{TextViewState, input::Copy},
    component::{
        ActiveTheme, Sizable,
        button::{Button, ButtonVariants},
        menu::{ContextMenuExt, PopupMenuItem},
        text::TextView,
        tooltip::Tooltip,
    },
    div,
};

use crate::zoom::{AppZoom, ZOOM_STEP};
use crate::{
    BackToList,
    blitz_view::{BlitzMailView, BlitzSizing},
    keymap, links,
    mail::message::ParsedEmail,
    text_style::{copy_selection, message_text_box, message_text_style, selected_text},
};

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ViewMode {
    Blitz,
    Textview,
    Both,
}

impl ViewMode {
    fn shows_textview(self) -> bool {
        matches!(self, ViewMode::Both | ViewMode::Textview)
    }

    fn shows_blitz(self) -> bool {
        matches!(self, ViewMode::Both | ViewMode::Blitz)
    }
}

impl EventEmitter<CloseMessageEvent> for MailViewer {}

impl Focusable for MailViewer {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// Emitted when the user requests to return from a message back to the thread list.
struct CloseMessageEvent;

pub struct MailViewer {
    focus_handle: FocusHandle,
    email: ParsedEmail,
    mode: ViewMode,
    allow_remote_images: bool,
    show_back: bool,
    /// Built strictly from the email's genuine `text/plain` part.
    text_state: Option<Entity<TextViewState>>,
    /// Built strictly from the email's genuine `text/html` part.
    blitz: Option<Entity<BlitzMailView>>,
}

impl MailViewer {
    pub fn new(
        email: ParsedEmail,
        mode: ViewMode,
        allow_remote_images: bool,
        show_back: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let text_state = email.rich_text.as_ref().map(|text| {
            cx.new(|cx| {
                if text.is_long() {
                    TextViewState::html(&text.html(None), cx)
                } else {
                    TextViewState::markdown(&text.markdown(None), cx)
                }
            })
        });
        let blitz = email.html.clone().map(|blitz_html| {
            cx.new(|cx| {
                BlitzMailView::new(
                    blitz_html,
                    allow_remote_images,
                    BlitzSizing::FillViewport,
                    cx,
                )
            })
        });
        let mode = match (blitz.is_some(), text_state.is_some()) {
            (true, true) => mode,
            (true, false) => ViewMode::Blitz,
            (false, _) => ViewMode::Textview,
        };
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);

        Self {
            focus_handle,
            email,
            mode,
            allow_remote_images,
            show_back,
            text_state,
            blitz,
        }
    }

    fn toggle_remote_images(&mut self, cx: &mut Context<Self>) {
        self.allow_remote_images = !self.allow_remote_images;
        let allow = self.allow_remote_images;
        if let Some(blitz) = &self.blitz {
            blitz.update(cx, |blitz, cx| {
                blitz.set_allow_remote_images(allow, cx);
            });
        }
        cx.notify();
    }

    fn set_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        if self.mode == mode {
            return;
        }
        self.mode = mode;
        cx.notify();
    }

    fn change_zoom(&mut self, delta: Option<f32>, window: &mut Window, cx: &mut Context<Self>) {
        let changed = match delta {
            Some(d) => AppZoom::step(d, window, cx),
            None => AppZoom::reset(window, cx),
        };
        if changed {
            if let Some(blitz) = &self.blitz {
                blitz.update(cx, |_, cx| cx.notify());
            }
            cx.notify();
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let border = theme.border;
        let muted_fg = theme.muted_foreground;
        let header_bg = theme.secondary;

        let mode_btn = |id: &'static str, label: &'static str, target: ViewMode| {
            let active = self.mode == target;
            let btn = Button::new(id).small().label(label);
            let btn = if active { btn.primary() } else { btn.outline() };
            btn.on_click(cx.listener(move |this, _, _, cx| {
                this.set_mode(target, cx);
            }))
        };

        let mut row = div()
            .flex()
            .flex_row()
            .items_start()
            .justify_between()
            .gap_4()
            .px_4()
            .py_3()
            .bg(header_bg)
            .border_b_1()
            .border_color(border);

        if self.show_back {
            row = row.child(
                Button::new("back-to-list")
                    .small()
                    .outline()
                    .label("← Back")
                    .on_click(cx.listener(|_this, _, _, cx| {
                        cx.emit(CloseMessageEvent);
                    })),
            );
        }

        let mut row = row.child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .child(self.email.subject.clone()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted_fg)
                        .truncate()
                        .child(format!(
                            "From: {}  |  To: {}  |  Date: {}",
                            self.email.from, self.email.to, self.email.date
                        )),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted_fg)
                        .truncate()
                        .child(format!("Source: {}", self.email.source_label)),
                ),
        );

        if self.blitz.is_some() {
            let mut controls = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .flex_shrink_0()
                .child({
                    let label = if self.allow_remote_images {
                        "Remote Images: On"
                    } else {
                        "Load Remote Images"
                    };
                    let btn = Button::new("toggle-remote-images").small().label(label);
                    let btn = if self.allow_remote_images {
                        btn.primary()
                    } else {
                        btn.outline()
                    };
                    btn.on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_remote_images(cx);
                    }))
                });
            if self.text_state.is_some() {
                controls = controls
                    .child(mode_btn("mode-blitz", "HTML", ViewMode::Blitz))
                    .child(mode_btn("mode-textview", "Plain Text", ViewMode::Textview))
                    .child(mode_btn("mode-both", "Side-by-Side", ViewMode::Both));
            }
            row = row.child(controls);
        }

        row
    }

    fn render_pane_title(title: &str, subtitle: &str, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .px_3()
            .py_1()
            .bg(theme.muted)
            .border_b_1()
            .border_color(theme.border)
            .text_xs()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.to_string()),
            )
            .child(
                div()
                    .text_color(theme.muted_foreground)
                    .truncate()
                    .child(subtitle.to_string()),
            )
    }
}

impl Render for MailViewer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let border = theme.border;
        let bg = theme.background;

        let show_blitz = self.blitz.is_some() && self.mode.shows_blitz();
        let show_textview =
            self.text_state.is_some() && (!show_blitz || self.mode.shows_textview());

        let remote_label = if self.allow_remote_images {
            "remote images allowed"
        } else {
            "remote images blocked"
        };

        let mut content = div()
            .flex()
            .flex_row()
            .flex_1()
            .min_h_0()
            .size_full()
            .overflow_hidden();

        if let Some(text_state) = self.text_state.as_ref().filter(|_| show_textview) {
            let mut pane = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .h_full()
                .bg(bg);

            if show_blitz {
                pane = pane.border_r_1().border_color(border);
            }

            pane = pane
                .child(Self::render_pane_title(
                    "Plain Text",
                    if self.email.text_converted {
                        "Converted from HTML"
                    } else {
                        ""
                    },
                    cx,
                ))
                .child(
                    message_text_box(self.email.text_converted, cx)
                        .flex_1()
                        .min_h_0()
                        .p_4()
                        .overflow_hidden()
                        .child(
                            TextView::new(text_state)
                                .style(message_text_style())
                                .scrollable(true)
                                .selectable(true)
                                .on_link_click(|url, _event, _window, cx| links::open(url, cx))
                                .link_tooltip(|url, window, cx| {
                                    Tooltip::new(url.clone()).build(window, cx)
                                }),
                        )
                        // Left empty, and so not shown, when nothing is selected.
                        .context_menu(|menu, window, cx| match selected_text(window, cx) {
                            Some(text) => menu.item(
                                PopupMenuItem::new("Copy").action(Box::new(Copy)).on_click(
                                    move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            text.clone(),
                                        ));
                                    },
                                ),
                            ),
                            None => menu,
                        }),
                );

            content = content.child(pane);
        } else if !show_blitz {
            content = content.child(
                div()
                    .flex_1()
                    .p_6()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("(Empty email body)"),
            );
        }

        if let Some(blitz) = self.blitz.as_ref().filter(|_| show_blitz) {
            let subtitle = remote_label.to_string();
            let pane = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .h_full()
                .bg(bg)
                .child(Self::render_pane_title("HTML", &subtitle, cx))
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .size_full()
                        .overflow_hidden()
                        .child(blitz.clone()),
                );

            content = content.child(pane);
        }

        div()
            .track_focus(&self.focus_handle)
            .key_context("MailViewer")
            // Before the text view's own.
            .capture_action(cx.listener(|_this, _: &Copy, window, cx| {
                if copy_selection(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &BackToList, _, cx| {
                if this.show_back {
                    cx.emit(CloseMessageEvent);
                }
            }))
            .on_action(cx.listener(|this, _: &keymap::ZoomIn, window, cx| {
                this.change_zoom(Some(ZOOM_STEP), window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ZoomOut, window, cx| {
                this.change_zoom(Some(-ZOOM_STEP), window, cx);
            }))
            .on_action(cx.listener(|this, _: &keymap::ZoomReset, window, cx| {
                this.change_zoom(None, window, cx);
            }))
            .flex()
            .flex_col()
            .size_full()
            .bg(bg)
            .text_color(theme.foreground)
            .child(self.render_header(cx))
            .child(content)
    }
}
