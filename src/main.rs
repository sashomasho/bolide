mod blitz_view;
mod html2text;
mod keymap;
mod mail;
mod notmuch_db;
mod thread_list;
mod thread_view;
mod zoom;

use blitz_view::{BlitzMailView, BlitzSizing};
use clap::{Parser, ValueEnum};
use gpui_kit::component::{
    ActiveTheme, Sizable,
    button::{Button, ButtonVariants},
    text::{TextView, TextViewState},
    tooltip::Tooltip,
};
use gpui_kit::*;
use keymap::{DismissOverlay, HELP_SECTIONS, Quit, ToggleHelp, ZoomIn, ZoomOut, ZoomReset};
use mail::{ParsedEmail, load_email, sample_email};
use std::path::PathBuf;
use thread_list::{OpenThreadEvent, ThreadListView};
use thread_view::{ThreadView, ThreadViewEvent};
use zoom::{AppZoom, ZOOM_STEP};

actions!(mail_viewer, [BackToList]);

#[derive(Parser, Debug)]
#[command(
    name = "gpui-mail-viewer",
    about = "Native-Wayland GPUI notmuch email client (Astroid-inspired) with Blitz HTML rendering"
)]
struct Cli {
    /// Initial notmuch search query (used when not opening a single Maildir file)
    #[arg(short, long, default_value = "tag:inbox")]
    query: String,

    /// Open a single Maildir file or folder directly instead of the notmuch thread list
    #[arg(short, long)]
    file: Option<PathBuf>,

    /// Render the built-in rich HTML sample email directly
    #[arg(long)]
    sample: bool,

    /// Initial message render mode
    #[arg(long, value_enum, default_value_t = ViewMode::Blitz)]
    mode: ViewMode,

    /// Allow Blitz to load remote http(s) images and styles by default
    #[arg(long)]
    allow_remote_images: bool,

    /// Initial application zoom factor (e.g. 1.2 for 120%, clamped to 0.6..=2.5)
    #[arg(long, default_value_t = 1.0)]
    zoom: f32,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
enum ViewMode {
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

/// Emitted when the user requests to return from a message back to the thread list.
struct CloseMessageEvent;

struct MailViewer {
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

impl EventEmitter<CloseMessageEvent> for MailViewer {}

impl Focusable for MailViewer {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl MailViewer {
    fn new(
        email: ParsedEmail,
        mode: ViewMode,
        allow_remote_images: bool,
        show_back: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let text_state = email
            .text_html
            .as_deref()
            .map(|text_html| cx.new(|cx| TextViewState::html(text_html, cx)));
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
                    .child(mode_btn("mode-blitz", "HTML (Blitz)", ViewMode::Blitz))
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
        let show_textview = self.text_state.is_some() && (!show_blitz || self.mode.shows_textview());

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
                .child(Self::render_pane_title("Plain Text", "native GPUI TextView", cx))
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .p_4()
                        .overflow_hidden()
                        .child(
                            TextView::new(text_state)
                                .scrollable(true)
                                .selectable(true)
                                .on_link_click(|url, _event, _window, cx| {
                                    if url.starts_with("http://")
                                        || url.starts_with("https://")
                                        || url.starts_with("mailto:")
                                    {
                                        cx.open_url(url);
                                    }
                                })
                                .link_tooltip(|url, window, cx| {
                                    Tooltip::new(url.clone()).build(window, cx)
                                }),
                        ),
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
            let subtitle = format!("blitz-dom + vello_cpu (pure Rust) · {remote_label}");
            let pane = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .h_full()
                .bg(bg)
                .child(Self::render_pane_title("Blitz", &subtitle, cx))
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
            .on_action(cx.listener(|this, _: &BackToList, _, cx| {
                if this.show_back {
                    cx.emit(CloseMessageEvent);
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, window, cx| {
                this.change_zoom(Some(ZOOM_STEP), window, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, window, cx| {
                this.change_zoom(Some(-ZOOM_STEP), window, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomReset, window, cx| {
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

/// Top-level Astroid-style workspace: shows the notmuch `ThreadListView`, and
/// switches into a multi-message `ThreadView` when the user opens a thread.
struct AppView {
    thread_list: Entity<ThreadListView>,
    active_thread: Option<Entity<ThreadView>>,
    help_open: bool,
    help_focus: FocusHandle,
    open_error: Option<String>,
    default_use_textview: bool,
    allow_remote_images: bool,
    _list_sub: Subscription,
    _thread_sub: Option<Subscription>,
}

impl AppView {
    fn new(
        initial_query: String,
        default_mode: ViewMode,
        allow_remote_images: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let thread_list = cx.new(|cx| ThreadListView::new(initial_query, window, cx));

        let list_sub = cx.subscribe_in(
            &thread_list,
            window,
            |this, _list, event: &OpenThreadEvent, window, cx| {
                this.open_thread(&event.thread_id, window, cx);
            },
        );

        Self {
            thread_list,
            active_thread: None,
            help_open: false,
            help_focus: cx.focus_handle(),
            open_error: None,
            default_use_textview: default_mode == ViewMode::Textview,
            allow_remote_images,
            _list_sub: list_sub,
            _thread_sub: None,
        }
    }

    fn open_thread(&mut self, thread_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        match notmuch_db::load_thread_messages(thread_id) {
            Ok(detail) => {
                let allow_remote = self.allow_remote_images;
                let use_tv = self.default_use_textview;
                let view = cx.new(|cx| ThreadView::new(detail, allow_remote, use_tv, window, cx));
                let sub = cx.subscribe_in(
                    &view,
                    window,
                    |this, _view, event: &ThreadViewEvent, window, cx| match event {
                        ThreadViewEvent::Close => this.close_thread(window, cx),
                        ThreadViewEvent::StepThread(delta) => {
                            let next_id = this
                                .thread_list
                                .update(cx, |list, cx| list.step_and_get_thread_id(*delta, cx));
                            if let Some(id) = next_id {
                                this.open_thread(&id, window, cx);
                            }
                        }
                    },
                );
                self.active_thread = Some(view);
                self._thread_sub = Some(sub);
                self.open_error = None;
            }
            Err(err) => {
                self.open_error = Some(format!("Could not open thread {thread_id}: {err:#}"));
            }
        }
        cx.notify();
    }

    fn close_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active_thread = None;
        self._thread_sub = None;
        self.thread_list.update(cx, |list, cx| {
            list.focus_list(window, cx);
        });
        cx.notify();
    }

    fn open_help(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.help_open = true;
        window.focus(&self.help_focus, cx);
        cx.notify();
    }

    fn close_help(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.help_open {
            return;
        }
        self.help_open = false;
        if let Some(thread) = &self.active_thread {
            thread.update(cx, |t, cx| t.focus_thread(window, cx));
        } else {
            self.thread_list
                .update(cx, |list, cx| list.focus_list(window, cx));
        }
        cx.notify();
    }

    fn change_zoom(&mut self, delta: Option<f32>, window: &mut Window, cx: &mut Context<Self>) {
        let changed = match delta {
            Some(d) => AppZoom::step(d, window, cx),
            None => AppZoom::reset(window, cx),
        };
        if changed {
            if let Some(thread) = &self.active_thread {
                thread.update(cx, |t, cx| t.on_zoom_changed(cx));
            }
            self.thread_list.update(cx, |_, cx| cx.notify());
            cx.notify();
        }
    }

    fn render_help_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mut sections = div().flex().flex_col().gap_4();

        for section in HELP_SECTIONS {
            let mut rows = div().flex().flex_col().gap_1();
            for entry in section.entries {
                rows = rows.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_6()
                        .py_0p5()
                        .text_xs()
                        .child(
                            div()
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .bg(theme.muted)
                                .text_color(theme.foreground)
                                .font_weight(FontWeight::MEDIUM)
                                .child(entry.keys),
                        )
                        .child(
                            div()
                                .text_color(theme.muted_foreground)
                                .child(entry.description),
                        ),
                );
            }
            sections = sections.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child(section.title),
                    )
                    .child(rows),
            );
        }

        div()
            .id("help-overlay-backdrop")
            .track_focus(&self.help_focus)
            .key_context("HelpOverlay")
            .on_action(cx.listener(|this, _: &DismissOverlay, window, cx| {
                this.close_help(window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_help(window, cx);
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
                    .id("help-overlay-card")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(rems(35.0))
                    .max_h(rems(42.5))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_4()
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
                            .justify_between()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Keyboard Shortcuts"),
                            )
                            .child(
                                Button::new("close-help")
                                    .xsmall()
                                    .outline()
                                    .label("Esc / ?")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_help(window, cx);
                                    })),
                            ),
                    )
                    .child(sections),
            )
    }
}

impl Render for AppView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let body: AnyElement = if let Some(thread) = &self.active_thread {
            div().size_full().child(thread.clone()).into_any_element()
        } else {
            let mut root = div().flex().flex_col().size_full();
            if let Some(err) = &self.open_error {
                root = root.child(
                    div()
                        .px_3()
                        .py_1()
                        .bg(theme.danger)
                        .text_color(theme.danger_foreground)
                        .text_xs()
                        .child(err.clone()),
                );
            }
            root.child(self.thread_list.clone()).into_any_element()
        };

        let mut container = div()
            .relative()
            .size_full()
            .on_action(cx.listener(|this, _: &ToggleHelp, window, cx| {
                if this.help_open {
                    this.close_help(window, cx);
                } else {
                    this.open_help(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ZoomIn, window, cx| {
                this.change_zoom(Some(ZOOM_STEP), window, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomOut, window, cx| {
                this.change_zoom(Some(-ZOOM_STEP), window, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomReset, window, cx| {
                this.change_zoom(None, window, cx);
            }))
            .child(body);

        if self.help_open {
            container = container.child(self.render_help_overlay(cx));
        }

        container
    }
}

fn main() {
    let cli = Cli::parse();
    let mode = cli.mode;
    let allow_remote_images = cli.allow_remote_images;
    let initial_zoom = cli.zoom;

    // Optional single-message mode (`--sample` or `--file <path>`).
    let single_email = if cli.sample {
        Some(sample_email())
    } else if let Some(path) = &cli.file {
        match load_email(path) {
            Ok(email) => Some(email),
            Err(err) => {
                eprintln!("Error: {err:#}");
                std::process::exit(1);
            }
        }
    } else {
        None
    };

    let initial_query = cli.query;
    let window_title = match &single_email {
        Some(email) => format!("GPUI Mail — {}", email.subject),
        None => format!("GPUI Notmuch — {initial_query}"),
    };

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);

            cx.on_action(|_: &Quit, cx| cx.quit());
            keymap::bind_default_keys(cx);
            cx.bind_keys([
                KeyBinding::new("escape", BackToList, Some("MailViewer")),
                KeyBinding::new("q", BackToList, Some("MailViewer")),
            ]);

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1280.0), px(860.0)),
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some(window_title.into()),
                    ..Default::default()
                }),
                ..Default::default()
            };

            if let Some(email) = single_email {
                gpui_kit::open_window(options, cx, move |window, cx| {
                    AppZoom::apply_initial(initial_zoom, window, cx);
                    cx.new(|cx| {
                        MailViewer::new(email, mode, allow_remote_images, false, window, cx)
                    })
                })
                .detach_and_log_err(cx);
            } else {
                gpui_kit::open_window(options, cx, move |window, cx| {
                    AppZoom::apply_initial(initial_zoom, window, cx);
                    cx.new(|cx| AppView::new(initial_query, mode, allow_remote_images, window, cx))
                })
                .detach_and_log_err(cx);
            }
        });
}
