mod addresses;
mod attachments;
mod autosave;
mod base16;
mod blitz_view;
mod calendar;
mod compose;
mod compose_view;
mod config;
mod crypto;
mod dates;
mod editor;
mod menu;
mod perf;
mod query_history;
mod event_card;
mod filters;
mod find;
mod html2text;
mod icons;
mod keymap;
mod mail;
mod notmuch_db;
mod sidebar;
mod recipients;
mod subject;
mod themes;
mod tag_complete;
#[cfg(test)]
mod unicode_stress;
mod wheel;
mod thread_list;
mod thread_view;
mod toolbar;
mod zoom;

use attachments::{
    AttachmentMeta, AttachmentOp, OpenOutcome, attachment_icon, attachment_kind, format_size,
    render_attachment_name,
};
use blitz_view::{BlitzMailView, BlitzSizing};
use clap::{Parser, ValueEnum};
use compose::ComposeStart;
use compose_view::{ComposeEvent, ComposeInit, ComposeView};
use config::{AppConfig, BodyPref, DEFAULT_SIDEBAR_WIDTH_PX, SavedSearch, ThemePref, load_config};
use gpui_kit::component::{
    ActiveTheme, Icon, IconName, Sizable, Theme, ThemeMode,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState, Position},
    text::{TextView, TextViewState},
    tooltip::Tooltip,
};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use icons::{effective_search_icon, lucide_icon, search_icons, total_icon_count};
use keymap::{
    AttachClose, AttachDown, AttachOpen, AttachSave, AttachSaveAll, AttachSaveAs, AttachSelect1,
    AttachSelect2, AttachSelect3, AttachSelect4, AttachSelect5, AttachSelect6, AttachSelect7,
    AttachPreview, AttachSelect8, AttachSelect9, AttachUp, CloseTab, LightboxClose, LightboxNext, LightboxOpen,
    LightboxActualSize, LightboxFit, LightboxPrev, LightboxSave, LightboxZoomIn, LightboxZoomOut,
    CompleteAccept, CompleteNext, CompletePrev,
    ComposeNew, ConfirmOverlay, DismissOverlay, FocusSidebar, HELP_SECTIONS, HelpFilterDone,
    HelpFilterEscape, HelpFocusFilter, HelpPageDown, HelpPageUp, HelpScrollDown, HelpScrollUp,
    MenuDown, MenuSelect,
    MenuUp, NewSearchTab, NextTab, OpenSavedSearch, SetTheme, PrevTab, Quit, SaveCurrentSearch, SelectTab1, SelectTab2,
    SelectTab3, SelectTab4, SelectTab5, SelectTab6, SelectTab7, SelectTab8, SelectTab9, ToggleHelp,
    ToggleSidebar, TogglePerf, TogglePreview, UndoTag, ZoomIn, ZoomOut, ZoomReset,
};
use mail::{ParsedEmail, load_email, sample_email};
use menu::{MenuItem, MenuRequest, MenuRun};
use notmuch_db::{BatchTagUpdate, DbRevision, TagChange, TagUpdate, parse_tag_ops};
use sidebar::{SidebarEvent, SidebarMenuTarget, SidebarView};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tag_complete::{
    TagEditCompletion, accept_tag_edit, complete_tag_edit, fit_tags_in_lines, preview_tag_edit,
    toggle_remove_tag_token,
};
use thread_list::{ThreadListEvent, ThreadListView, tag_colors};
use thread_view::{ThreadView, ThreadViewEvent};
use zoom::{AppZoom, ZOOM_STEP};

actions!(mail_viewer, [BackToList]);

#[derive(Parser, Debug)]
#[command(
    name = "bolide",
    about = "Native-Wayland notmuch email client (Astroid-inspired)"
)]
struct Cli {
    /// Path to a TOML config file (default: $XDG_CONFIG_HOME/bolide/config.toml)
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,

    /// Initial notmuch search query (overrides first `[[searches]]` entry / `tag:inbox`)
    #[arg(short, long)]
    query: Option<String>,

    /// Open a single Maildir file or folder directly instead of the notmuch thread list
    #[arg(short, long)]
    file: Option<PathBuf>,

    /// Render the built-in rich HTML sample email directly
    #[arg(long)]
    sample: bool,

    /// Initial message render mode (overrides `[display] body`)
    #[arg(long, value_enum)]
    mode: Option<ViewMode>,

    /// Allow HTML emails to load remote http(s) images and styles by default
    #[arg(long)]
    allow_remote_images: bool,

    /// Initial application zoom factor (e.g. 1.2 for 120%, clamped to 0.6..=2.5)
    #[arg(long)]
    zoom: Option<f32>,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, ValueEnum)]
enum ViewMode {
    #[value(name = "html", alias = "blitz")]
    Blitz,
    #[value(name = "text", alias = "textview")]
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
                .child(Self::render_pane_title("Plain Text", "", cx))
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

const MAX_UNDO_HISTORY: usize = 50;

#[derive(Clone, Debug)]
struct UndoEntry {
    label: String,
    thread_ids: Vec<String>,
    changes: Vec<TagChange>,
}

#[derive(Clone, Debug)]
enum TagTarget {
    Threads {
        thread_ids: Vec<String>,
        title: String,
        subtitle: String,
        current_tags: Vec<String>,
    },
    Messages {
        thread_id: String,
        message_ids: Vec<String>,
        title: String,
        subtitle: String,
        current_tags: Vec<String>,
    },
}

impl TagTarget {
    fn title(&self) -> &str {
        match self {
            TagTarget::Threads { title, .. } | TagTarget::Messages { title, .. } => title,
        }
    }

    fn subtitle(&self) -> &str {
        match self {
            TagTarget::Threads { subtitle, .. } | TagTarget::Messages { subtitle, .. } => subtitle,
        }
    }

    fn current_tags(&self) -> &[String] {
        match self {
            TagTarget::Threads { current_tags, .. } | TagTarget::Messages { current_tags, .. } => {
                current_tags
            }
        }
    }
}

struct BulkConfirmState {
    thread_ids: Vec<String>,
    add: Vec<String>,
    remove: Vec<String>,
    label: String,
    prompt: String,
    is_danger: bool,
}

struct AttachmentConfirmState {
    message_path: PathBuf,
    index: usize,
    name: String,
    reason: String,
}

struct AttachmentModalState {
    message_path: PathBuf,
    from: String,
    items: Vec<AttachmentMeta>,
    cursor: usize,
    error: Option<String>,
    focus_handle: FocusHandle,
}

/// The image lightbox: a message's image attachments, one at a time.
struct LightboxState {
    message_path: PathBuf,
    items: Vec<AttachmentMeta>,
    cursor: usize,
    /// The shown image, decoded in the background (`None` while it loads).
    image: Option<Result<Arc<RenderImage>, String>>,
    /// Bumped per load, so a late one for an image stepped past is dropped.
    generation: u64,
    focus_handle: FocusHandle,
    /// Screen px per image px; `None` fits the image to the window.
    zoom: Option<f32>,
    /// How far the image is moved from the middle, in px.
    pan: (f32, f32),
    /// A drag in progress: where the mouse went down and the pan then.
    drag: Option<(Point<Pixels>, (f32, f32))>,
    /// Where the image area was painted, for zooming about the mouse.
    stage: Rc<Cell<Bounds<Pixels>>>,
}

/// The most the lightbox zooms, in screen px per image px.
const LIGHTBOX_MAX_ZOOM: f32 = 16.0;
/// The space the lightbox keeps for its bar and the arrows on each side.
const LIGHTBOX_BAR_H: f32 = 56.0;
const LIGHTBOX_ARROW_W: f32 = 72.0;
const LIGHTBOX_BOTTOM: f32 = 32.0;

/// The shown image's size and how far it fits, in px.
#[derive(Clone, Copy)]
struct LightboxGeometry {
    /// The image at 1:1, in px.
    w: f32,
    h: f32,
    /// The scale that fits it in the area (at most 1).
    fit: f32,
    /// The area the image is shown in.
    area_w: f32,
    area_h: f32,
}

impl LightboxGeometry {
    fn of(lb: &LightboxState, window: &Window) -> Option<Self> {
        let Some(Ok(image)) = &lb.image else {
            return None;
        };
        let size = image.size(0);
        let scale_factor = window.scale_factor();
        let (w, h) = (
            (size.width.0 as f32 / scale_factor).max(1.0),
            (size.height.0 as f32 / scale_factor).max(1.0),
        );
        let viewport = window.viewport_size();
        let (area_w, area_h) = (
            (f32::from(viewport.width) - 2.0 * LIGHTBOX_ARROW_W).max(64.0),
            (f32::from(viewport.height) - LIGHTBOX_BAR_H - LIGHTBOX_BOTTOM).max(64.0),
        );
        let fit = (area_w / w).min(area_h / h).min(1.0);
        Some(Self { w, h, fit, area_w, area_h })
    }

    fn scale(&self, zoom: Option<f32>) -> f32 {
        zoom.unwrap_or(self.fit)
    }

    /// `pan` kept so the image never leaves a gap it could fill: an image
    /// smaller than the area stays in the middle.
    fn clamp_pan(&self, scale: f32, pan: (f32, f32)) -> (f32, f32) {
        clamp_pan(pan, (self.w * scale, self.h * scale), (self.area_w, self.area_h))
    }
}

/// `pan` kept so an image of size `shown` covers as much of `area` as it can.
fn clamp_pan(pan: (f32, f32), shown: (f32, f32), area: (f32, f32)) -> (f32, f32) {
    let axis = |p: f32, s: f32, a: f32| {
        let slack = ((s - a) / 2.0).max(0.0);
        p.clamp(-slack, slack)
    };
    (axis(pan.0, shown.0, area.0), axis(pan.1, shown.1, area.1))
}

/// The pan that keeps the image point under `anchor` (from the area's
/// middle) in place when the scale goes from `old` to `new`.
fn pan_about(pan: (f32, f32), anchor: (f32, f32), old: f32, new: f32) -> (f32, f32) {
    let k = new / old;
    (
        anchor.0 - (anchor.0 - pan.0) * k,
        anchor.1 - (anchor.1 - pan.1) * k,
    )
}

struct TagPromptState {
    target: TagTarget,
    input: Entity<InputState>,
    all_tags: Vec<String>,
    /// Walking the suggestions with ↑/↓ (C-n/C-p), vim-style: each one is
    /// put in the text as it is reached.
    walk: Option<TagWalk>,
    _sub: Subscription,
}

/// Suggestions being walked in the tag prompt, and what was typed before.
struct TagWalk {
    typed: String,
    /// Caret (byte) in `typed`.
    caret: usize,
    /// The completion for `typed`, its candidates cut to those shown.
    comp: TagEditCompletion,
    /// The walked-to suggestion; `None` shows what was typed.
    sel: Option<usize>,
}

/// Wait after the list cursor stops before loading the preview, so holding
/// `j` doesn't load every thread it passes.
const PREVIEW_DEBOUNCE: Duration = Duration::from_millis(120);

/// The preview pane beside a search tab's list (`[display] preview-pane`).
#[derive(Default)]
struct PreviewPane {
    /// The thread the list cursor is on: loading, or shown.
    wanted: Option<String>,
    shown: Option<PreviewThread>,
    /// Move focus into the preview once `wanted` shows (Enter came first).
    focus_when_shown: bool,
    load_task: Option<Task<()>>,
    /// Marks the shown thread read after `preview-read-delay`.
    read_task: Option<Task<()>>,
}

struct PreviewThread {
    view: Entity<ThreadView>,
    thread_id: String,
    _sub: Subscription,
}

impl PreviewPane {
    fn clear(&mut self) {
        *self = Self::default();
    }

    fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.shown
            .as_ref()
            .is_some_and(|p| p.view.focus_handle(cx).contains_focused(window, cx))
    }
}

enum TabKind {
    Search {
        view: Entity<ThreadListView>,
        query: String,
        preview: PreviewPane,
        _sub: Subscription,
        /// Follows the list cursor for the preview pane.
        _observe: Subscription,
    },
    Thread {
        view: Entity<ThreadView>,
        thread_id: String,
        subject: String,
        /// Search tab that spawned this thread (used for `J`/`K` stepping and
        /// returning cleanly when closing the thread tab).
        source_list: WeakEntity<ThreadListView>,
        _sub: Subscription,
    },
    Compose {
        view: Entity<ComposeView>,
        title: String,
        _sub: Subscription,
    },
}

struct WorkspaceTab {
    id: u64,
    kind: TabKind,
}

impl WorkspaceTab {
    fn label(&self) -> String {
        match &self.kind {
            TabKind::Search { query, .. } => {
                let q = query.trim();
                if q.is_empty() {
                    "*".to_string()
                } else {
                    q.to_string()
                }
            }
            TabKind::Thread { subject, .. } => subject.clone(),
            TabKind::Compose { title, .. } => title.clone(),
        }
    }

    fn is_search(&self) -> bool {
        matches!(self.kind, TabKind::Search { .. })
    }

    fn is_compose(&self) -> bool {
        matches!(self.kind, TabKind::Compose { .. })
    }
}

struct SearchEditorState {
    /// Original name when editing an existing saved search; `None` when creating a new one.
    old_name: Option<String>,
    name_input: Entity<InputState>,
    query_input: Entity<InputState>,
    group_input: Entity<InputState>,
    icon_filter_input: Entity<InputState>,
    selected_icon: Option<String>,
    _subs: Vec<Subscription>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TagFeedback {
    RecordUndo,
    Undone,
    Silent,
}

#[derive(Clone, Debug)]
enum ContextMenuAction {
    OpenSearch { query: String, new_tab: bool },
    EditSearch(SavedSearch),
    RequestDeleteSearch(String),
    MoveEntry { name: String, delta: isize },
    CopyQuery(String),
    ToggleGroup(String),
    MoveGroup { name: String, delta: isize },
    NewSearch { group: Option<String> },
    ToggleSidebar,
    Attachment {
        message_path: PathBuf,
        index: usize,
        name: String,
        op: AttachmentOp,
    },
    /// An item of a menu a view asked for (`menu::MenuRequest`).
    Run(MenuRun),
    CloseTab(u64),
    /// Close every tab but `keep` (only those right of it with `right_only`);
    /// compose tabs stay.
    CloseOtherTabs { keep: u64, right_only: bool },
    Copy { text: String, what: &'static str },
    NewSearchTab,
    ComposeNew,
}

#[derive(Clone, Debug)]
enum ContextMenuEntry {
    Item {
        icon: &'static str,
        label: String,
        shortcut: Option<SharedString>,
        enabled: bool,
        action: ContextMenuAction,
    },
    Separator,
}

struct ContextMenuState {
    position: Point<Pixels>,
    header: Option<String>,
    entries: Vec<ContextMenuEntry>,
    selected: usize,
    focus: FocusHandle,
}

/// Top-level Astroid-style multi-tab workspace: keeps any number of notmuch
/// search tabs and open thread tabs side-by-side with a saved-searches sidebar,
/// shared undo, tagging, and zoom synchronization.
struct AppView {
    sidebar: Entity<SidebarView>,
    _sidebar_sub: Subscription,
    tabs: Vec<WorkspaceTab>,
    active_tab: usize,
    next_tab_id: u64,
    help_open: bool,
    help_focus: FocusHandle,
    /// The help screen's filter (new each time it opens) and list scroll.
    help_filter: Option<(Entity<InputState>, Subscription)>,
    help_scroll: ScrollHandle,
    undo_confirm_open: bool,
    undo_confirm_focus: FocusHandle,
    delete_confirm_target: Option<String>,
    delete_confirm_focus: FocusHandle,
    bulk_confirm: Option<BulkConfirmState>,
    bulk_confirm_focus: FocusHandle,
    attachment_confirm: Option<AttachmentConfirmState>,
    attachment_confirm_focus: FocusHandle,
    attachment_modal: Option<AttachmentModalState>,
    lightbox: Option<LightboxState>,
    context_menu: Option<ContextMenuState>,
    tag_prompt: Option<TagPromptState>,
    search_editor: Option<SearchEditorState>,
    undo_stack: Vec<UndoEntry>,
    toast: Option<(String, bool)>,
    toast_generation: u64,
    default_use_textview: bool,
    allow_remote_images: bool,
    sidebar_drag: Option<(Pixels, u32)>,
    /// Dragging the divider between the thread list and the preview pane:
    /// `(start x, start list width)`.
    split_drag: Option<(Pixels, u32)>,
    last_db_rev: Option<DbRevision>,
    checking_db_rev: bool,
    config_stamp: Option<ConfigStamp>,
    _poll_task: Task<()>,
    _config_watch_task: Task<()>,
    _activation_sub: Subscription,
    _quit_sub: Subscription,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ConfigStamp {
    modified: Option<SystemTime>,
    len: u64,
    #[cfg(unix)]
    ino: u64,
}

fn config_file_stamp(path: &Path) -> Option<ConfigStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some(ConfigStamp {
        modified: meta.modified().ok(),
        len: meta.len(),
        #[cfg(unix)]
        ino: std::os::unix::fs::MetadataExt::ino(&meta),
    })
}

impl AppView {
    fn new(
        initial_query: String,
        default_mode: ViewMode,
        allow_remote_images: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let sidebar = cx.new(|cx| SidebarView::new(Some(initial_query.clone()), cx));
        let sidebar_sub = cx.subscribe_in(
            &sidebar,
            window,
            |this, _sidebar, event: &SidebarEvent, window, cx| match event {
                SidebarEvent::OpenSearch { query, new_tab } => {
                    this.open_saved_search(query.clone(), *new_tab, window, cx);
                }
                SidebarEvent::RequestAddSearch { group } => {
                    this.open_search_editor(
                        None,
                        String::new(),
                        String::new(),
                        None,
                        group.clone(),
                        window,
                        cx,
                    );
                }
                SidebarEvent::RequestEditSearch(entry) => {
                    this.open_search_editor(
                        Some(entry.name.clone()),
                        entry.name.clone(),
                        entry.query.clone(),
                        entry.icon.clone(),
                        entry.group.clone(),
                        window,
                        cx,
                    );
                }
                SidebarEvent::RequestDeleteSearch(entry) => {
                    this.request_delete_saved_search(entry.name.clone(), window, cx);
                }
                SidebarEvent::ReorderSearches(names) => {
                    this.reorder_saved_searches(names, cx);
                }
                SidebarEvent::OpenContextMenu {
                    target,
                    position,
                    collapsed,
                } => {
                    this.open_sidebar_context_menu(target, *position, *collapsed, window, cx);
                }
                SidebarEvent::ReturnFocus => {
                    this.focus_active_tab(window, cx);
                }
            },
        );

        let activation_sub = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.check_config_reload(window, cx);
                this.check_db_revision(cx);
            }
        });

        let quit_sub = cx.on_app_quit(|this, cx| {
            this.flush_compose_autosaves(cx);
            async {}
        });

        let weak_self = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            let _ = weak_self.update(cx, |this, cx| {
                this.flush_compose_autosaves(cx);
            });
            true
        });

        let config_watch_task = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(2))
                    .await;
                let alive = this
                    .update_in(cx, |this, window, cx| {
                        this.check_config_reload(window, cx);
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });

        let initial_config_stamp = config_file_stamp(&AppConfig::global(cx).path);

        let poll_task = cx.spawn(async move |this, cx| {
            loop {
                let secs = this
                    .update(cx, |_, cx| AppConfig::global(cx).poll_seconds)
                    .unwrap_or(0);
                let sleep_secs = if secs == 0 { 5 } else { secs };
                cx.background_executor()
                    .timer(Duration::from_secs(sleep_secs as u64))
                    .await;
                let alive = this
                    .update(cx, |this, cx| {
                        if AppConfig::global(cx).poll_seconds > 0 {
                            this.check_db_revision(cx);
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });

        let mut this = Self {
            sidebar,
            _sidebar_sub: sidebar_sub,
            tabs: Vec::new(),
            active_tab: 0,
            next_tab_id: 1,
            help_open: false,
            help_focus: cx.focus_handle(),
            help_filter: None,
            help_scroll: ScrollHandle::new(),
            undo_confirm_open: false,
            undo_confirm_focus: cx.focus_handle(),
            delete_confirm_target: None,
            delete_confirm_focus: cx.focus_handle(),
            bulk_confirm: None,
            bulk_confirm_focus: cx.focus_handle(),
            attachment_confirm: None,
            attachment_confirm_focus: cx.focus_handle(),
            attachment_modal: None,
            lightbox: None,
            context_menu: None,
            tag_prompt: None,
            search_editor: None,
            undo_stack: Vec::new(),
            toast: None,
            toast_generation: 0,
            default_use_textview: default_mode == ViewMode::Textview,
            allow_remote_images,
            sidebar_drag: None,
            split_drag: None,
            last_db_rev: None,
            checking_db_rev: false,
            config_stamp: initial_config_stamp,
            _poll_task: poll_task,
            _config_watch_task: config_watch_task,
            _activation_sub: activation_sub,
            _quit_sub: quit_sub,
        };
        this.open_search_tab(initial_query, false, window, cx);
        this.check_db_revision(cx);
        this.recover_autosaved_drafts(window, cx);

        let config_errors = AppConfig::global(cx).errors.clone();
        if !config_errors.is_empty() {
            for err in &config_errors {
                eprintln!("config warning: {err}");
            }
            let summary = if config_errors.len() == 1 {
                format!("Config warning: {}", config_errors[0])
            } else {
                format!(
                    "Config warning ({} issues): {}",
                    config_errors.len(),
                    config_errors[0]
                )
            };
            this.show_toast(summary, true, cx);
        }

        this
    }

    fn alloc_tab_id(&mut self) -> u64 {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        id
    }

    /// Poll notmuch's cheap Xapian revision counter on a background thread; if
    /// it advanced (new mail, external tag edits, etc.), incrementally update
    /// every open search tab, open thread tab, and sidebar unread count.
    fn check_db_revision(&mut self, cx: &mut Context<Self>) {
        if self.checking_db_rev {
            return;
        }
        self.checking_db_rev = true;
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async { notmuch_db::db_revision() })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.checking_db_rev = false;
                let Ok(rev) = res else {
                    // Transient lock error (e.g. mid `notmuch new`); retry next poll.
                    return;
                };
                if this.last_db_rev.as_ref() == Some(&rev) {
                    return;
                }
                let had_prev = this.last_db_rev.replace(rev.clone()).is_some();
                if !had_prev {
                    return;
                }
                this.sidebar.update(cx, |s, cx| s.refresh_counts(cx));
                for tab in &this.tabs {
                    if let TabKind::Search { view, .. } = &tab.kind {
                        view.update(cx, |list, cx| list.on_db_revision(rev.clone(), cx));
                    }
                }
                for view in this.thread_views() {
                    view.update(cx, |t, cx| t.on_db_revision(rev.clone(), cx));
                }
            });
        })
        .detach();
    }

    /// Every open thread view: thread tabs and the search tabs' previews.
    fn thread_views(&self) -> Vec<Entity<ThreadView>> {
        self.tabs
            .iter()
            .filter_map(|tab| match &tab.kind {
                TabKind::Thread { view, .. } => Some(view.clone()),
                TabKind::Search { preview, .. } => preview.shown.as_ref().map(|p| p.view.clone()),
                TabKind::Compose { .. } => None,
            })
            .collect()
    }

    fn notify_lists_and_compose(&self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            match &tab.kind {
                TabKind::Search { view, .. } => view.update(cx, |_, cx| cx.notify()),
                TabKind::Compose { view, .. } => view.update(cx, |_, cx| cx.notify()),
                TabKind::Thread { .. } => {}
            }
        }
    }

    fn focus_active_tab(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab) else {
            return;
        };
        match &tab.kind {
            TabKind::Search { view, .. } => {
                view.update(cx, |list, cx| list.focus_list(window, cx));
            }
            TabKind::Thread { view, .. } => {
                view.update(cx, |t, cx| t.focus_thread(window, cx));
            }
            TabKind::Compose { view, .. } => {
                view.update(cx, |c, cx| c.focus(window, cx));
            }
        }
    }

    fn restore_focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(lb) = &self.lightbox {
            window.focus(&lb.focus_handle, cx);
        } else if let Some(modal) = &self.attachment_modal {
            window.focus(&modal.focus_handle, cx);
        } else {
            self.focus_active_tab(window, cx);
        }
    }

    fn default_new_tab_query(&self, cx: &App) -> String {
        if let Some(TabKind::Search { query, .. }) =
            self.tabs.get(self.active_tab).map(|t| &t.kind)
        {
            return query.clone();
        }
        for tab in &self.tabs {
            if let TabKind::Search { query, .. } = &tab.kind {
                return query.clone();
            }
        }
        AppConfig::global(cx).default_startup_query()
    }

    fn open_search_tab(
        &mut self,
        query: String,
        focus_query: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab_id = self.alloc_tab_id();
        let initial_query = query.clone();
        let view = cx.new(|cx| ThreadListView::new(initial_query, window, cx));

        let sub = cx.subscribe_in(
            &view,
            window,
            move |this, _list, event: &ThreadListEvent, window, cx| match event {
                ThreadListEvent::OpenThread { thread_id, in_tab } => {
                    if *in_tab || !AppConfig::global(cx).preview_pane {
                        this.open_thread_from_tab(tab_id, thread_id, window, cx);
                    } else {
                        this.enter_preview(tab_id, thread_id, window, cx);
                    }
                }
                ThreadListEvent::QueryChanged { query } => {
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                        if let TabKind::Search { query: q, .. } = &mut tab.kind {
                            *q = query.clone();
                        }
                    }
                    this.sync_sidebar_active_query(cx);
                    this.sidebar.update(cx, |s, cx| s.refresh_counts(cx));
                    cx.notify();
                }
                ThreadListEvent::MutateThreadsTags {
                    thread_ids,
                    add,
                    remove,
                    label,
                    confirm,
                } => {
                    if let Some((prompt, is_danger)) = confirm {
                        this.open_bulk_confirm(
                            BulkConfirmState {
                                thread_ids: thread_ids.clone(),
                                add: add.clone(),
                                remove: remove.clone(),
                                label: label.clone(),
                                prompt: prompt.clone(),
                                is_danger: *is_danger,
                            },
                            window,
                            cx,
                        );
                    } else {
                        this.run_threads_tag_mutation(
                            thread_ids.clone(),
                            add.clone(),
                            remove.clone(),
                            label.clone(),
                            cx,
                        );
                    }
                }
                ThreadListEvent::PromptThreadsTags {
                    thread_ids,
                    title,
                    subtitle,
                    current_tags,
                } => {
                    this.open_tag_prompt(
                        TagTarget::Threads {
                            thread_ids: thread_ids.clone(),
                            title: title.clone(),
                            subtitle: subtitle.clone(),
                            current_tags: current_tags.clone(),
                        },
                        window,
                        cx,
                    );
                }
                ThreadListEvent::SearchSender { thread_id } => {
                    this.open_sender_search_for_thread(thread_id.clone(), window, cx);
                }
                ThreadListEvent::OpenContextMenu(req) => {
                    this.open_requested_menu(req, window, cx);
                }
                ThreadListEvent::Toast(text, is_error) => {
                    this.show_toast(text.clone(), *is_error, cx);
                }
                ThreadListEvent::PersistDisplayWidth { key, width_px } => {
                    this.persist_display_width(key, *width_px, cx);
                }
            },
        );

        let observe = cx.observe_in(&view, window, move |this, _list, window, cx| {
            this.sync_preview(tab_id, window, cx);
        });

        let focus_view = view.clone();
        self.tabs.push(WorkspaceTab {
            id: tab_id,
            kind: TabKind::Search {
                view,
                query,
                preview: PreviewPane::default(),
                _sub: sub,
                _observe: observe,
            },
        });
        self.active_tab = self.tabs.len() - 1;
        if focus_query {
            focus_view.update(cx, |list, cx| list.focus_query_bar(window, cx));
        } else {
            focus_view.update(cx, |list, cx| list.focus_list(window, cx));
        }
        self.sync_sidebar_active_query(cx);
        cx.notify();
    }

    fn sync_sidebar_active_query(&self, cx: &mut Context<Self>) {
        let active_q = match self.tabs.get(self.active_tab).map(|t| &t.kind) {
            Some(TabKind::Search { query, .. }) => Some(query.clone()),
            _ => None,
        };
        self.sidebar
            .update(cx, |s, cx| s.set_active_query(active_q, cx));
    }

    fn open_saved_search(
        &mut self,
        query: String,
        new_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !new_tab {
            if let Some(existing_ix) = self.tabs.iter().position(|t| match &t.kind {
                TabKind::Search { query: q, .. } => q.trim() == query.trim(),
                _ => false,
            }) {
                self.active_tab = existing_ix;
                self.focus_active_tab(window, cx);
                self.sync_sidebar_active_query(cx);
                cx.notify();
                return;
            }
        }
        self.open_search_tab(query, false, window, cx);
    }

    fn select_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() || ix == self.active_tab {
            return;
        }
        self.active_tab = ix;
        self.focus_active_tab(window, cx);
        self.sync_sidebar_active_query(cx);
        cx.notify();
    }

    fn step_tab(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let len = self.tabs.len();
        if len <= 1 {
            return;
        }
        let next = ((self.active_tab as isize + delta).rem_euclid(len as isize)) as usize;
        self.select_tab(next, window, cx);
    }

    fn close_tab_at(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() <= 1 || ix >= self.tabs.len() {
            return;
        }
        // Protect unsaved or in-progress compose tabs with a confirmation modal.
        if let TabKind::Compose { view, .. } = &self.tabs[ix].kind {
            let v = view.read(cx);
            if v.is_dirty() || v.is_busy() {
                let view = view.clone();
                self.active_tab = ix;
                view.update(cx, |c, cx| c.request_close(window, cx));
                cx.notify();
                return;
            }
        }
        self.force_close_tab_at(ix, window, cx);
    }

    fn force_close_tab_at(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tabs.len() <= 1 || ix >= self.tabs.len() {
            return;
        }
        let was_active = ix == self.active_tab;
        let removed = self.tabs.remove(ix);

        if was_active {
            // When closing a thread tab, jump back to the search tab that opened it if still open.
            let return_ix = match &removed.kind {
                TabKind::Thread { source_list, .. } => source_list.upgrade().and_then(|src| {
                    self.tabs.iter().position(|t| match &t.kind {
                        TabKind::Search { view, .. } => view.entity_id() == src.entity_id(),
                        _ => false,
                    })
                }),
                TabKind::Search { .. } | TabKind::Compose { .. } => None,
            };
            self.active_tab =
                return_ix.unwrap_or_else(|| ix.min(self.tabs.len().saturating_sub(1)));
            self.focus_active_tab(window, cx);
        } else if ix < self.active_tab {
            self.active_tab -= 1;
        }
        self.sync_sidebar_active_query(cx);
        cx.notify();
    }

    fn close_tab_by_id(&mut self, tab_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.tabs.iter().position(|t| t.id == tab_id) {
            self.close_tab_at(ix, window, cx);
        }
    }

    fn force_close_tab_by_id(&mut self, tab_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.tabs.iter().position(|t| t.id == tab_id) {
            self.force_close_tab_at(ix, window, cx);
        }
    }

    fn open_compose_tab(
        &mut self,
        start: ComposeStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_compose_tab_with(ComposeInit::Fresh(start), window, cx);
    }

    fn flush_compose_autosaves(&mut self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            if let TabKind::Compose { view, .. } = &tab.kind {
                view.update(cx, |compose, cx| compose.flush_autosave_sync(cx));
            }
        }
    }

    fn recover_autosaved_drafts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match autosave::list() {
            Ok(found) if !found.is_empty() => {
                let count = found.len();
                for item in found {
                    self.open_compose_tab_with(
                        ComposeInit::Recovered {
                            key: item.key,
                            draft: item.record.draft,
                            from: item.record.start,
                        },
                        window,
                        cx,
                    );
                }
                let msg = if count == 1 {
                    "Recovered 1 unsent message".to_string()
                } else {
                    format!("Recovered {count} unsent messages")
                };
                self.show_toast(msg, false, cx);
            }
            Ok(_) => {}
            Err(err) => {
                eprintln!("autosave recovery failed: {err}");
            }
        }
    }

    fn open_compose_tab_with(
        &mut self,
        init: ComposeInit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab_id = self.next_tab_id;
        self.next_tab_id += 1;
        let initial_title = match &init {
            ComposeInit::Fresh(s) => ComposeView::tab_title_for(s, ""),
            ComposeInit::Recovered { draft, from, .. } => {
                ComposeView::tab_title_for(from, &draft.subject)
            }
        };
        let view = cx.new(|cx| ComposeView::new(init, window, cx));
        let sub = cx.subscribe_in(
            &view,
            window,
            move |this, _, event: &ComposeEvent, window, cx| match event {
                ComposeEvent::TitleChanged(title) => {
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                        if let TabKind::Compose { title: t, .. } = &mut tab.kind {
                            *t = title.clone();
                        }
                    }
                    cx.notify();
                }
                ComposeEvent::Sent { result } => {
                    let mut notes: Vec<String> = Vec::new();
                    if let Some(folder) = &result.saved_to {
                        notes.push(format!("saved to {folder}"));
                    }
                    let mut had_warn = false;
                    if let Some(e) = &result.save_error {
                        notes.push(format!("Sent copy failed: {e}"));
                        had_warn = true;
                    }
                    if let Some(e) = &result.draft_error {
                        notes.push(format!("old draft stayed: {e}"));
                        had_warn = true;
                    }
                    if let Some(e) = &result.tag_error {
                        notes.push(format!("tag update failed: {e}"));
                        had_warn = true;
                    }
                    let msg = if notes.is_empty() {
                        "Message sent".to_string()
                    } else {
                        format!("Message sent ({})", notes.join("; "))
                    };
                    this.show_toast(msg, had_warn, cx);
                    this.force_close_tab_by_id(tab_id, window, cx);
                    this.check_db_revision(cx);
                }
                ComposeEvent::DraftSaved {
                    folder,
                    cleanup_error,
                } => {
                    if let Some(err) = cleanup_error {
                        this.show_toast(
                            format!("Draft saved in {folder}, but old copy stayed: {err}"),
                            true,
                            cx,
                        );
                    } else {
                        this.show_toast(format!("Draft saved in {folder}"), false, cx);
                    }
                    this.check_db_revision(cx);
                }
                ComposeEvent::Status(msg) => {
                    this.show_toast(msg.clone(), false, cx);
                }
                ComposeEvent::ConfirmedClose => {
                    this.force_close_tab_by_id(tab_id, window, cx);
                }
            },
        );
        self.tabs.push(WorkspaceTab {
            id: tab_id,
            kind: TabKind::Compose {
                view,
                title: initial_title,
                _sub: sub,
            },
        });
        self.active_tab = self.tabs.len() - 1;
        self.sync_sidebar_active_query(cx);
        self.focus_active_tab(window, cx);
        cx.notify();
    }

    fn show_toast(&mut self, message: String, is_error: bool, cx: &mut Context<Self>) {
        self.toast_generation = self.toast_generation.wrapping_add(1);
        let generation = self.toast_generation;
        self.toast = Some((message, is_error));
        cx.notify();

        let timeout = if is_error {
            Duration::from_secs(6)
        } else {
            Duration::from_millis(3500)
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(timeout).await;
            let _ = this.update(cx, |this, cx| {
                if this.toast_generation == generation {
                    this.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn apply_tag_update_result(
        &mut self,
        result: anyhow::Result<TagUpdate>,
        label: String,
        feedback: TagFeedback,
        cx: &mut Context<Self>,
    ) {
        let batch = result.map(|update| {
            let changes = update.changes.clone();
            BatchTagUpdate {
                updates: vec![update],
                changes,
            }
        });
        self.apply_batch_tag_update_result(batch, label, feedback, cx);
    }

    fn apply_batch_tag_update_result(
        &mut self,
        result: anyhow::Result<BatchTagUpdate>,
        label: String,
        feedback: TagFeedback,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(batch) => {
                // Propagate live tag updates to EVERY open search tab and matching thread tab.
                let thread_views = self.thread_views();
                for update in &batch.updates {
                    for tab in &self.tabs {
                        if let TabKind::Search { view, .. } = &tab.kind {
                            view.update(cx, |list, cx| list.apply_tag_update(update, cx));
                        }
                    }
                    for view in &thread_views {
                        view.update(cx, |t, cx| t.apply_tag_update(update, cx));
                    }
                }
                self.sidebar.update(cx, |s, cx| s.refresh_counts(cx));
                if !batch.changes.is_empty() {
                    self.check_db_revision(cx);
                }
                match feedback {
                    TagFeedback::Silent => {}
                    TagFeedback::RecordUndo => {
                        if batch.changes.is_empty() {
                            self.show_toast(format!("{label} (no change)"), false, cx);
                        } else {
                            let thread_ids =
                                batch.updates.into_iter().map(|u| u.thread_id).collect();
                            self.undo_stack.push(UndoEntry {
                                label: label.clone(),
                                thread_ids,
                                changes: batch.changes,
                            });
                            if self.undo_stack.len() > MAX_UNDO_HISTORY {
                                self.undo_stack.remove(0);
                            }
                            self.show_toast(format!("{label} · u to undo"), false, cx);
                        }
                    }
                    TagFeedback::Undone => {
                        if batch.changes.is_empty() {
                            self.show_toast(format!("{label} (no change)"), false, cx);
                        } else {
                            self.show_toast(format!("Undone: {label}"), false, cx);
                        }
                    }
                }
            }
            Err(err) => {
                self.show_toast(format!("Tag error: {err:#}"), true, cx);
            }
        }
    }

    fn mark_thread_read_silently(&mut self, thread_id: String, cx: &mut Context<Self>) {
        let queries = self.active_search_queries();
        let remove = vec!["unread".to_string()];
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { notmuch_db::tag_thread(&thread_id, &[], &remove, &queries) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.apply_tag_update_result(res, String::new(), TagFeedback::Silent, cx);
            });
        })
        .detach();
    }

    fn open_sender_search_for_thread(
        &mut self,
        thread_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { notmuch_db::first_sender_query(&thread_id) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match res {
                Ok(Some(query)) => this.open_search_tab(query, false, window, cx),
                Ok(None) => this.show_toast("No sender address found".to_string(), false, cx),
                Err(err) => {
                    this.show_toast(format!("Could not look up sender: {err:#}"), true, cx);
                }
            });
        })
        .detach();
    }

    fn active_search_queries(&self) -> Vec<String> {
        let mut seen = std::collections::BTreeSet::new();
        let mut out = Vec::new();
        for tab in &self.tabs {
            if let TabKind::Search { query, .. } = &tab.kind {
                if seen.insert(query.clone()) {
                    out.push(query.clone());
                }
            }
        }
        out
    }

    fn run_thread_tag_mutation(
        &mut self,
        thread_id: String,
        add: Vec<String>,
        remove: Vec<String>,
        label: String,
        cx: &mut Context<Self>,
    ) {
        self.run_threads_tag_mutation(vec![thread_id], add, remove, label, cx);
    }

    fn run_threads_tag_mutation(
        &mut self,
        thread_ids: Vec<String>,
        add: Vec<String>,
        remove: Vec<String>,
        label: String,
        cx: &mut Context<Self>,
    ) {
        if thread_ids.is_empty() || (add.is_empty() && remove.is_empty()) {
            return;
        }
        let queries = self.active_search_queries();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { notmuch_db::tag_threads(&thread_ids, &add, &remove, &queries) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.apply_batch_tag_update_result(res, label, TagFeedback::RecordUndo, cx);
            });
        })
        .detach();
    }

    fn run_messages_tag_mutation(
        &mut self,
        thread_id: String,
        message_ids: Vec<String>,
        add: Vec<String>,
        remove: Vec<String>,
        label: String,
        cx: &mut Context<Self>,
    ) {
        if message_ids.is_empty() || (add.is_empty() && remove.is_empty()) {
            return;
        }
        let queries = self.active_search_queries();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    notmuch_db::tag_messages(&thread_id, &message_ids, &add, &remove, &queries)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.apply_tag_update_result(res, label, TagFeedback::RecordUndo, cx);
            });
        })
        .detach();
    }

    fn open_bulk_confirm(
        &mut self,
        state: BulkConfirmState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.help_open = false;
        self.undo_confirm_open = false;
        self.tag_prompt = None;
        self.search_editor = None;
        self.context_menu = None;
        self.delete_confirm_target = None;
        self.attachment_confirm = None;
        self.attachment_modal = None;
        self.bulk_confirm = Some(state);
        window.focus(&self.bulk_confirm_focus, cx);
        cx.notify();
    }

    fn close_bulk_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.bulk_confirm.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    fn confirm_bulk_mutation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.bulk_confirm.take() else {
            return;
        };
        self.restore_focus(window, cx);
        self.run_threads_tag_mutation(
            state.thread_ids,
            state.add,
            state.remove,
            state.label,
            cx,
        );
        cx.notify();
    }

    fn request_undo_last_tag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.undo_stack.is_empty() {
            self.show_toast("Nothing to undo".to_string(), false, cx);
            return;
        }
        self.help_open = false;
        self.tag_prompt = None;
        self.search_editor = None;
        self.context_menu = None;
        self.delete_confirm_target = None;
        self.bulk_confirm = None;
        self.attachment_confirm = None;
        self.attachment_modal = None;
        self.undo_confirm_open = true;
        window.focus(&self.undo_confirm_focus, cx);
        cx.notify();
    }

    fn close_undo_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.undo_confirm_open {
            return;
        }
        self.undo_confirm_open = false;
        self.restore_focus(window, cx);
        cx.notify();
    }

    fn confirm_undo_last_tag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.undo_confirm_open = false;
        self.restore_focus(window, cx);
        let Some(entry) = self.undo_stack.pop() else {
            cx.notify();
            return;
        };
        let label = entry.label;
        let thread_ids = entry.thread_ids;
        let changes = entry.changes;
        let queries = self.active_search_queries();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { notmuch_db::undo_batch(&thread_ids, &changes, &queries) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.apply_batch_tag_update_result(res, label, TagFeedback::Undone, cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn open_tag_prompt(&mut self, target: TagTarget, window: &mut Window, cx: &mut Context<Self>) {
        self.help_open = false;
        self.undo_confirm_open = false;
        self.search_editor = None;
        self.context_menu = None;
        self.delete_confirm_target = None;
        self.bulk_confirm = None;
        self.attachment_confirm = None;
        self.attachment_modal = None;
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("+add -remove (↑/↓ choose, Tab accept, Enter apply)")
        });
        let input_focus = input.read(cx).focus_handle(cx);
        window.focus(&input_focus, cx);

        let sub = cx.subscribe_in(
            &input,
            window,
            |this, _input, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.submit_tag_prompt(window, cx),
                InputEvent::Change => {
                    // Typing takes the walked-to suggestion as typed text.
                    if let Some(prompt) = &mut this.tag_prompt {
                        prompt.walk = None;
                    }
                    cx.notify();
                }
                _ => {}
            },
        );

        self.tag_prompt = Some(TagPromptState {
            target,
            input,
            all_tags: Vec::new(),
            walk: None,
            _sub: sub,
        });

        cx.spawn(async move |this, cx| {
            let tags = cx
                .background_executor()
                .spawn(async { notmuch_db::all_tags().unwrap_or_default() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some(prompt) = &mut this.tag_prompt {
                    prompt.all_tags = tags;
                    cx.notify();
                }
            });
        })
        .detach();

        cx.notify();
    }

    fn close_tag_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tag_prompt.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    /// What was typed and its completion: while walking, the list stays the
    /// one for what was typed.
    fn tag_prompt_completion(&self, cx: &App) -> Option<(String, TagEditCompletion)> {
        let prompt = self.tag_prompt.as_ref()?;
        if let Some(walk) = &prompt.walk {
            return Some((walk.typed.clone(), walk.comp.clone()));
        }
        let state = prompt.input.read(cx);
        let raw = state.value().to_string();
        let caret = state.cursor();
        let comp = complete_tag_edit(&raw, caret, &prompt.all_tags, prompt.target.current_tags());
        Some((raw, comp))
    }

    fn tag_prompt_shown_count(candidates: &[String]) -> usize {
        // Card inner width is 34rem - 2 * 1.25rem = 31.5rem; fill up to 3 rows.
        fit_tags_in_lines(candidates, 3, 31.5)
    }

    /// Walk the suggestions: put the next (`delta` 1) or previous (-1) one in
    /// the text, and past either end what was typed.
    fn step_tag_prompt_suggestion(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.tag_prompt.as_ref().is_some_and(|p| p.walk.is_none()) {
            let Some((typed, mut comp)) = self.tag_prompt_completion(cx) else {
                return;
            };
            comp.candidates.truncate(Self::tag_prompt_shown_count(&comp.candidates));
            if comp.candidates.is_empty() {
                return;
            }
            let Some(prompt) = &mut self.tag_prompt else {
                return;
            };
            let caret = prompt.input.read(cx).cursor();
            prompt.walk = Some(TagWalk { typed, caret, comp, sel: None });
        }
        let Some(walk) = self.tag_prompt.as_mut().and_then(|p| p.walk.as_mut()) else {
            return;
        };
        // Positions 0..n are the suggestions, n is what was typed.
        let n = walk.comp.candidates.len() as isize;
        let cur = walk.sel.map_or(n, |i| i as isize);
        let next = (cur + delta).rem_euclid(n + 1);
        walk.sel = (next < n).then_some(next as usize);
        let (text, caret) = match walk.sel {
            Some(ix) => preview_tag_edit(&walk.typed, &walk.comp, &walk.comp.candidates[ix]),
            None => (walk.typed.clone(), walk.caret),
        };
        self.set_tag_prompt_text(text, caret, window, cx);
    }

    /// Put back what was typed before walking. False when not walking.
    fn cancel_tag_prompt_walk(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(walk) = self.tag_prompt.as_mut().and_then(|p| p.walk.take()) else {
            return false;
        };
        self.set_tag_prompt_text(walk.typed, walk.caret, window, cx);
        true
    }

    /// Set the tag prompt's text (no change event) with the caret at `caret_byte`.
    fn set_tag_prompt_text(
        &mut self,
        text: String,
        caret_byte: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(prompt) = &self.tag_prompt else {
            return;
        };
        let col = text[..caret_byte].encode_utf16().count() as u32;
        prompt.input.clone().update(cx, |state, cx| {
            state.set_value(text, window, cx);
            state.set_cursor_position(Position::new(0, col), window, cx);
        });
        cx.notify();
    }

    /// Accept suggestion `explicit_ix`, else the walked-to one, else the first:
    /// it goes in with a space after.
    fn accept_tag_prompt_suggestion(
        &mut self,
        explicit_ix: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((typed, comp)) = self.tag_prompt_completion(cx) else {
            return;
        };
        let shown_len = Self::tag_prompt_shown_count(&comp.candidates);
        if shown_len == 0 {
            return;
        }
        let walked = self
            .tag_prompt
            .as_mut()
            .and_then(|p| p.walk.take())
            .and_then(|w| w.sel);
        let ix = explicit_ix.or(walked).unwrap_or(0).min(shown_len - 1);
        let (next, caret_byte) = accept_tag_edit(&typed, &comp, &comp.candidates[ix]);
        self.set_tag_prompt_text(next, caret_byte, window, cx);
    }

    fn toggle_tag_prompt_remove(
        &mut self,
        tag: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(prompt) = &mut self.tag_prompt else {
            return;
        };
        let input = prompt.input.clone();
        let current = input.read(cx).value().to_string();
        let next = toggle_remove_tag_token(&current, tag);
        let col = next.encode_utf16().count() as u32;
        prompt.walk = None;
        input.update(cx, |state, cx| {
            state.set_value(next, window, cx);
            state.set_cursor_position(Position::new(0, col), window, cx);
        });
        cx.notify();
    }

    fn submit_tag_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(prompt) = self.tag_prompt.take() else {
            return;
        };
        let raw = prompt.input.read(cx).value().to_string();
        self.restore_focus(window, cx);
        let (add, remove) = parse_tag_ops(&raw);
        if add.is_empty() && remove.is_empty() {
            cx.notify();
            return;
        }
        let base_label = format_tag_label(&add, &remove);
        match prompt.target {
            TagTarget::Threads { thread_ids, .. } => {
                let n = thread_ids.len();
                let label = if n > 1 {
                    format!("{base_label} ({n} threads)")
                } else {
                    base_label.clone()
                };
                let adds_destructive =
                    add.iter().any(|t| t == "deleted" || t == "spam");
                if n >= 500 || (n > 1 && adds_destructive) {
                    self.open_bulk_confirm(
                        BulkConfirmState {
                            thread_ids,
                            add,
                            remove,
                            label,
                            prompt: format!("Apply `{base_label}` to {n} threads?"),
                            is_danger: adds_destructive,
                        },
                        window,
                        cx,
                    );
                } else {
                    self.run_threads_tag_mutation(thread_ids, add, remove, label, cx);
                }
            }
            TagTarget::Messages {
                thread_id,
                message_ids,
                ..
            } => {
                let n = message_ids.len();
                let label = if n > 1 {
                    format!("{base_label} ({n} messages)")
                } else {
                    base_label
                };
                self.run_messages_tag_mutation(thread_id, message_ids, add, remove, label, cx);
            }
        }
        cx.notify();
    }

    fn build_thread_tab_kind(
        &mut self,
        tab_id: u64,
        thread_id: &str,
        source_list: WeakEntity<ThreadListView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<TabKind> {
        let t0 = std::time::Instant::now();
        let detail = notmuch_db::load_thread_messages(thread_id)?;
        let load_ms = perf::ms_since(t0);
        let had_unread = detail.messages.iter().any(|m| m.unread);
        let subject = detail.subject.clone();
        let allow_remote = self.allow_remote_images;
        let use_tv = self.default_use_textview;
        let view = cx.new(|cx| ThreadView::new(detail, allow_remote, use_tv, false, window, cx));
        view.update(cx, |v, _| v.load_ms = Some(load_ms));
        if had_unread {
            self.mark_thread_read_silently(thread_id.to_string(), cx);
        }
        let sub = self.subscribe_thread_view(&view, tab_id, false, window, cx);
        Ok(TabKind::Thread {
            view,
            thread_id: thread_id.to_string(),
            subject,
            source_list,
            _sub: sub,
        })
    }

    /// Route a thread view's events. `tab_id` is its thread tab, or with
    /// `preview` the search tab whose preview pane shows it.
    fn subscribe_thread_view(
        &mut self,
        view: &Entity<ThreadView>,
        tab_id: u64,
        preview: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe_in(
            view,
            window,
            move |this, _view, event: &ThreadViewEvent, window, cx| match event {
                ThreadViewEvent::Close if preview => this.focus_preview_list(tab_id, window, cx),
                ThreadViewEvent::Close => this.close_tab_by_id(tab_id, window, cx),
                ThreadViewEvent::StepThread(delta) if preview => {
                    this.step_preview(tab_id, *delta, cx);
                }
                ThreadViewEvent::StepThread(delta) => {
                    this.step_thread_in_tab(tab_id, *delta, window, cx);
                }
                ThreadViewEvent::MutateThreadTags {
                    thread_id,
                    add,
                    remove,
                    label,
                } => {
                    this.run_thread_tag_mutation(
                        thread_id.clone(),
                        add.clone(),
                        remove.clone(),
                        label.clone(),
                        cx,
                    );
                }
                ThreadViewEvent::MutateMessagesTags {
                    thread_id,
                    message_ids,
                    add,
                    remove,
                    label,
                } => {
                    this.run_messages_tag_mutation(
                        thread_id.clone(),
                        message_ids.clone(),
                        add.clone(),
                        remove.clone(),
                        label.clone(),
                        cx,
                    );
                }
                ThreadViewEvent::PromptMessagesTags {
                    thread_id,
                    message_ids,
                    title,
                    subtitle,
                    current_tags,
                } => {
                    this.open_tag_prompt(
                        TagTarget::Messages {
                            thread_id: thread_id.clone(),
                            message_ids: message_ids.clone(),
                            title: title.clone(),
                            subtitle: subtitle.clone(),
                            current_tags: current_tags.clone(),
                        },
                        window,
                        cx,
                    );
                }
                ThreadViewEvent::OpenSearchNewTab(query) => {
                    this.open_search_tab(query.clone(), false, window, cx);
                }
                ThreadViewEvent::OpenContextMenu(req) => {
                    this.open_requested_menu(req, window, cx);
                }
                ThreadViewEvent::Toast(text, is_error) => {
                    this.show_toast(text.clone(), *is_error, cx);
                }
                ThreadViewEvent::PreviewAttachments {
                    message_path,
                    items,
                    index,
                } => {
                    this.open_lightbox(message_path.clone(), items.clone(), *index, window, cx);
                }
                ThreadViewEvent::AttachmentAction {
                    message_path,
                    index,
                    name,
                    op,
                } => {
                    this.handle_attachment_op(
                        message_path.clone(),
                        *index,
                        name.clone(),
                        *op,
                        window,
                        cx,
                    );
                }
                ThreadViewEvent::OpenAttachmentMenu {
                    message_path,
                    index,
                    name,
                    previewable,
                    total_count,
                    position,
                } => {
                    this.open_attachment_context_menu(
                        message_path.clone(),
                        *index,
                        name.clone(),
                        *previewable,
                        *total_count,
                        *position,
                        window,
                        cx,
                    );
                }
                ThreadViewEvent::OpenAttachments {
                    message_path,
                    from,
                    items,
                    error,
                } => {
                    this.open_attachment_modal(
                        message_path.clone(),
                        from.clone(),
                        items.clone(),
                        error.clone(),
                        window,
                        cx,
                    );
                }
                ThreadViewEvent::OpenCompose(start) => {
                    this.open_compose_tab(start.clone(), window, cx);
                }
            },
        )
    }

    fn preview_mut(&mut self, tab_id: u64) -> Option<(&Entity<ThreadListView>, &mut PreviewPane)> {
        self.tabs.iter_mut().find(|t| t.id == tab_id).and_then(|t| match &mut t.kind {
            TabKind::Search { view, preview, .. } => Some((&*view, preview)),
            _ => None,
        })
    }

    /// Make a search tab's preview follow its list cursor (debounced).
    fn sync_preview(&mut self, tab_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if !AppConfig::global(cx).preview_pane {
            return;
        }
        let Some((list, preview)) = self.preview_mut(tab_id) else {
            return;
        };
        let selected = list.read(cx).selected_thread_id().map(str::to_string);
        if preview.wanted == selected {
            return;
        }
        preview.wanted = selected.clone();
        preview.read_task = None;
        preview.focus_when_shown = false;
        let Some(thread_id) = selected else {
            let had_focus = preview.has_focus(window, cx);
            preview.clear();
            if had_focus {
                self.focus_preview_list(tab_id, window, cx);
            }
            cx.notify();
            return;
        };
        if preview.shown.as_ref().is_some_and(|p| p.thread_id == thread_id) {
            // Back on the thread already shown (e.g. `j` then `k`).
            preview.load_task = None;
            let unread = preview.shown.as_ref().is_some_and(|p| p.view.read(cx).has_unread());
            self.schedule_preview_read(tab_id, thread_id, unread, cx);
            return;
        }
        // The first thread shows at once; later ones wait for the cursor to settle.
        let delay = if preview.shown.is_some() {
            PREVIEW_DEBOUNCE
        } else {
            Duration::ZERO
        };
        preview.load_task = Some(cx.spawn_in(window, async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let id = thread_id.clone();
            let t0 = std::time::Instant::now();
            let res = cx
                .background_executor()
                .spawn(async move { notmuch_db::load_thread_messages(&id) })
                .await;
            let load_ms = perf::ms_since(t0);
            let _ = this.update_in(cx, |this, window, cx| {
                this.show_preview(tab_id, thread_id, res, load_ms, window, cx);
            });
        }));
    }

    fn show_preview(
        &mut self,
        tab_id: u64,
        thread_id: String,
        res: anyhow::Result<notmuch_db::ThreadDetail>,
        load_ms: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, preview)) = self.preview_mut(tab_id) else {
            return;
        };
        if preview.wanted.as_deref() != Some(thread_id.as_str()) {
            return;
        }
        preview.load_task = None;
        let detail = match res {
            Ok(detail) => detail,
            Err(err) => {
                preview.shown = None;
                self.show_toast(format!("Could not preview thread {thread_id}: {err:#}"), true, cx);
                cx.notify();
                return;
            }
        };
        // Stepping with J/K inside the preview keeps focus there.
        let take_focus = preview.has_focus(window, cx) || std::mem::take(&mut preview.focus_when_shown);
        let unread = detail.messages.iter().any(|m| m.unread);
        let (allow_remote, use_tv) = (self.allow_remote_images, self.default_use_textview);
        let view = cx.new(|cx| ThreadView::new(detail, allow_remote, use_tv, true, window, cx));
        view.update(cx, |v, _| v.load_ms = Some(load_ms));
        let sub = self.subscribe_thread_view(&view, tab_id, true, window, cx);
        if let Some((_, preview)) = self.preview_mut(tab_id) {
            preview.shown = Some(PreviewThread {
                view: view.clone(),
                thread_id: thread_id.clone(),
                _sub: sub,
            });
        }
        if take_focus {
            view.update(cx, |t, cx| t.focus_thread(window, cx));
            if unread {
                self.mark_thread_read_silently(thread_id, cx);
            }
        } else {
            self.schedule_preview_read(tab_id, thread_id, unread, cx);
        }
        cx.notify();
    }

    /// Mark a previewed unread thread read once it has shown for
    /// `preview-read-delay` seconds (never when negative).
    fn schedule_preview_read(&mut self, tab_id: u64, thread_id: String, unread: bool, cx: &mut Context<Self>) {
        let delay = AppConfig::global(cx).preview_read_delay;
        let Some((_, preview)) = self.preview_mut(tab_id) else {
            return;
        };
        preview.read_task = None;
        if !unread || delay < 0.0 {
            return;
        }
        preview.read_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs_f32(delay))
                .await;
            let _ = this.update(cx, |this, cx| {
                let still_shown = this.preview_mut(tab_id).is_some_and(|(_, p)| {
                    p.shown.as_ref().is_some_and(|s| s.thread_id == thread_id)
                        && p.wanted.as_deref() == Some(thread_id.as_str())
                });
                if still_shown {
                    this.mark_thread_read_silently(thread_id, cx);
                }
            });
        }));
    }

    /// Enter on a list row with the preview pane: move into the preview
    /// (once it has loaded, if it is still loading).
    fn enter_preview(&mut self, tab_id: u64, thread_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_preview(tab_id, window, cx);
        let Some((_, preview)) = self.preview_mut(tab_id) else {
            return;
        };
        match &preview.shown {
            Some(shown) if shown.thread_id == thread_id => {
                let view = shown.view.clone();
                preview.read_task = None;
                view.update(cx, |t, cx| t.focus_thread(window, cx));
                if view.read(cx).has_unread() {
                    self.mark_thread_read_silently(thread_id.to_string(), cx);
                }
            }
            _ => preview.focus_when_shown = true,
        }
        cx.notify();
    }

    /// `q` / Esc in the preview: back to its list.
    fn focus_preview_list(&mut self, tab_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((list, _)) = self.preview_mut(tab_id) {
            list.clone().update(cx, |l, cx| l.focus_list(window, cx));
        }
    }

    /// `J` / `K` in the preview: move the list cursor; the preview follows.
    fn step_preview(&mut self, tab_id: u64, delta: isize, cx: &mut Context<Self>) {
        if let Some((list, _)) = self.preview_mut(tab_id) {
            list.clone().update(cx, |l, cx| {
                l.step_and_get_thread_id(delta, cx);
            });
        }
    }

    /// Show or drop every search tab's preview after `preview-pane` changed.
    fn refresh_previews(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on = AppConfig::global(cx).preview_pane;
        let mut refocus = None;
        let ids: Vec<u64> = self.tabs.iter().filter(|t| t.is_search()).map(|t| t.id).collect();
        for id in ids {
            if on {
                self.sync_preview(id, window, cx);
            } else if let Some((list, preview)) = self.preview_mut(id) {
                if preview.has_focus(window, cx) {
                    refocus = Some(list.clone());
                }
                preview.clear();
            }
            if let Some((list, _)) = self.preview_mut(id) {
                list.update(cx, |_, cx| cx.notify());
            }
        }
        if let Some(list) = refocus {
            list.update(cx, |l, cx| l.focus_list(window, cx));
        }
        cx.notify();
    }

    /// Switch to the theme `name` (from the status bar's theme menu) and save it.
    fn set_theme(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(pref) = ThemePref::from_name(name, &AppConfig::global(cx).user_themes) else {
            return;
        };
        if AppConfig::global(cx).theme != pref {
            cx.global_mut::<AppConfig>().theme = pref.clone();
            apply_window_appearance_and_zoom(AppZoom::factor(cx), window, cx);
            self.sidebar.update(cx, |_, cx| cx.notify());
            self.notify_lists_and_compose(cx);
            for view in self.thread_views() {
                view.update(cx, |_, cx| cx.notify());
            }
        }
        let path = AppConfig::global(cx).path.clone();
        if let Err(err) = config::set_display_str_on_disk(&path, "theme", pref.name()) {
            self.show_toast(format!("Could not save theme: {err:#}"), true, cx);
        } else {
            self.config_stamp = config_file_stamp(&path);
        }
        cx.notify();
    }

    fn toggle_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on = !AppConfig::global(cx).preview_pane;
        cx.global_mut::<AppConfig>().preview_pane = on;
        let path = AppConfig::global(cx).path.clone();
        if let Err(err) = config::set_display_bool_on_disk(&path, "preview-pane", on) {
            self.show_toast(format!("Could not save preview-pane: {err:#}"), true, cx);
        } else {
            self.config_stamp = config_file_stamp(&path);
        }
        self.refresh_previews(window, cx);
    }

    fn open_thread_from_tab(
        &mut self,
        source_tab_id: u64,
        thread_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Reuse an already-open tab for this thread instead of creating duplicates.
        if let Some(existing_ix) = self.tabs.iter().position(|t| match &t.kind {
            TabKind::Thread { thread_id: tid, .. } => tid == thread_id,
            _ => false,
        }) {
            self.select_tab(existing_ix, window, cx);
            return;
        }

        let source_list = self
            .tabs
            .iter()
            .find(|t| t.id == source_tab_id)
            .and_then(|t| match &t.kind {
                TabKind::Search { view, .. } => Some(view.downgrade()),
                _ => None,
            })
            .unwrap_or_else(|| WeakEntity::new_invalid());

        let tab_id = self.alloc_tab_id();
        match self.build_thread_tab_kind(tab_id, thread_id, source_list, window, cx) {
            Ok(kind) => {
                let insert_ix = (self.active_tab + 1).min(self.tabs.len());
                self.tabs.insert(insert_ix, WorkspaceTab { id: tab_id, kind });
                self.active_tab = insert_ix;
                cx.notify();
            }
            Err(err) => {
                self.show_toast(format!("Could not open thread {thread_id}: {err:#}"), true, cx);
            }
        }
    }

    fn step_thread_in_tab(
        &mut self,
        tab_id: u64,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(ix) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return;
        };
        let source_list = match &self.tabs[ix].kind {
            TabKind::Thread { source_list, .. } => source_list.clone(),
            _ => return,
        };
        let Some(list_entity) = source_list.upgrade() else {
            return;
        };
        let Some(next_id) = list_entity.update(cx, |list, cx| list.step_and_get_thread_id(delta, cx))
        else {
            return;
        };

        match self.build_thread_tab_kind(tab_id, &next_id, source_list, window, cx) {
            Ok(kind) => {
                self.tabs[ix].kind = kind;
                cx.notify();
            }
            Err(err) => {
                self.show_toast(format!("Could not open thread {next_id}: {err:#}"), true, cx);
            }
        }
    }

    fn open_help(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tag_prompt = None;
        self.undo_confirm_open = false;
        self.search_editor = None;
        self.context_menu = None;
        self.delete_confirm_target = None;
        self.bulk_confirm = None;
        self.attachment_confirm = None;
        self.attachment_modal = None;
        self.help_open = true;
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Filter  /"));
        let sub = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            match event {
                // Back to the list, where j/k scroll the matches.
                InputEvent::PressEnter { .. } => window.focus(&this.help_focus, cx),
                InputEvent::Change => {
                    this.help_scroll.set_offset(point(px(0.0), px(0.0)));
                    cx.notify();
                }
                _ => {}
            }
        });
        self.help_filter = Some((input, sub));
        self.help_scroll.set_offset(point(px(0.0), px(0.0)));
        window.focus(&self.help_focus, cx);
        cx.notify();
    }

    fn help_filter_text(&self, cx: &App) -> String {
        self.help_filter
            .as_ref()
            .map(|(input, _)| input.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// Esc in the filter: clear it, or close help when it is already empty.
    fn help_filter_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.help_filter_text(cx).is_empty() {
            self.close_help(window, cx);
            return;
        }
        if let Some((input, _)) = &self.help_filter {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        window.focus(&self.help_focus, cx);
        cx.notify();
    }

    fn scroll_help(&mut self, delta: f32, cx: &mut Context<Self>) {
        let (offset, max) = (self.help_scroll.offset(), self.help_scroll.max_offset());
        // The offset is negative once scrolled down.
        let y = (offset.y - px(delta)).max(-max.y).min(px(0.0));
        self.help_scroll.set_offset(point(offset.x, y));
        cx.notify();
    }

    fn page_help(&mut self, direction: f32, cx: &mut Context<Self>) {
        let page = f32::from(self.help_scroll.bounds().size.height) - 60.0;
        self.scroll_help(direction * page.max(60.0), cx);
    }

    fn close_help(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.help_open {
            return;
        }
        self.help_open = false;
        self.help_filter = None;
        self.restore_focus(window, cx);
        cx.notify();
    }

    fn check_config_reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = AppConfig::global(cx).path.clone();
        let next_stamp = config_file_stamp(&path);
        if next_stamp == self.config_stamp {
            return;
        }
        self.config_stamp = next_stamp;
        self.reload_config_live(window, cx);
    }

    /// Hot-reload `config.toml` from disk and apply every section live:
    /// display theme/font/zoom/html-zoom/row styling, tag colors & icons,
    /// saved searches, attachment/database settings, and `[keys.*]` bindings.
    fn reload_config_live(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (path, old_theme, old_font, old_zoom, old_html_zoom, old_keys, old_preview) = {
            let old = AppConfig::global(cx);
            (
                old.path.clone(),
                old.theme.clone(),
                old.font_family.clone(),
                old.zoom,
                old.html_zoom,
                old.keys.clone(),
                old.preview_pane,
            )
        };

        let mut reloaded = load_config(Some(&path));
        let keys_changed = reloaded.keys != old_keys;
        let appearance_changed =
            reloaded.theme != old_theme || reloaded.font_family != old_font || keys_changed;
        let zoom_changed = reloaded.zoom != old_zoom;
        let html_zoom_changed = (reloaded.html_zoom - old_html_zoom).abs() > 0.001;
        let preview_changed = reloaded.preview_pane != old_preview;

        self.default_use_textview = reloaded.body == BodyPref::Text;
        self.allow_remote_images = reloaded.allow_remote_images;
        filters::set_active(reloaded.part_filters.clone());

        if keys_changed {
            cx.clear_key_bindings();
            gpui_kit::init(cx);
            let key_errors = keymap::bind_keys_with_config(cx, &reloaded);
            reloaded.errors.extend(key_errors);
            cx.bind_keys([
                KeyBinding::new("escape", BackToList, Some("MailViewer")),
                KeyBinding::new("q", BackToList, Some("MailViewer")),
            ]);
        }

        let errors = reloaded.errors.clone();
        cx.set_global(reloaded);

        if appearance_changed || zoom_changed {
            let target_zoom = if zoom_changed {
                AppConfig::global(cx).zoom.unwrap_or(1.0)
            } else {
                AppZoom::factor(cx)
            };
            apply_window_appearance_and_zoom(target_zoom, window, cx);
        }

        self.sidebar.update(cx, |s, cx| s.reload_from_config(cx));
        self.notify_lists_and_compose(cx);
        for view in self.thread_views() {
            if zoom_changed || html_zoom_changed {
                view.update(cx, |t, cx| t.on_zoom_changed(cx));
            } else {
                view.update(cx, |_, cx| cx.notify());
            }
        }
        if preview_changed {
            self.refresh_previews(window, cx);
        }

        if !errors.is_empty() {
            for err in &errors {
                eprintln!("config warning: {err}");
            }
            let summary = if errors.len() == 1 {
                format!("Config warning: {}", errors[0])
            } else {
                format!("Config warning ({} issues): {}", errors.len(), errors[0])
            };
            self.show_toast(summary, true, cx);
        } else {
            self.show_toast("Reloaded config.toml".to_string(), false, cx);
        }
        cx.notify();
    }

    fn reload_config_and_notify(&mut self, cx: &mut Context<Self>) {
        let path = AppConfig::global(cx).path.clone();
        self.config_stamp = config_file_stamp(&path);
        let reloaded = load_config(Some(&path));
        cx.set_global(reloaded);
        self.sidebar.update(cx, |s, cx| s.reload_from_config(cx));
        self.notify_lists_and_compose(cx);
        for view in self.thread_views() {
            view.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn open_search_editor(
        &mut self,
        old_name: Option<String>,
        initial_name: String,
        initial_query: String,
        initial_icon: Option<String>,
        initial_group: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.help_open = false;
        self.undo_confirm_open = false;
        self.tag_prompt = None;
        self.context_menu = None;
        self.delete_confirm_target = None;
        self.bulk_confirm = None;
        self.attachment_confirm = None;
        self.attachment_modal = None;

        let name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Display name (e.g. Alerts, Receipts)")
                .default_value(initial_name)
        });
        let query_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Notmuch query (e.g. tag:alerts and date:7d..)")
                .default_value(initial_query)
        });
        let group_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Optional sidebar group (e.g. Work)")
                .default_value(initial_group.unwrap_or_default())
        });
        let icon_filter_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(format!(
                    "Filter {} Lucide icons (e.g. mail, bell, bug, work)…",
                    total_icon_count()
                ))
        });

        let name_focus = name_input.read(cx).focus_handle(cx);
        window.focus(&name_focus, cx);

        let sub_name = cx.subscribe_in(
            &name_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.submit_search_editor(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        );
        let sub_query = cx.subscribe_in(
            &query_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.submit_search_editor(window, cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            },
        );
        let sub_group = cx.subscribe_in(
            &group_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.submit_search_editor(window, cx),
                _ => {}
            },
        );
        let sub_icon = cx.subscribe_in(
            &icon_filter_input,
            window,
            |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            },
        );

        self.search_editor = Some(SearchEditorState {
            old_name,
            name_input,
            query_input,
            group_input,
            icon_filter_input,
            selected_icon: initial_icon,
            _subs: vec![sub_name, sub_query, sub_group, sub_icon],
        });
        cx.notify();
    }

    fn open_save_current_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = match self.tabs.get(self.active_tab).map(|t| &t.kind) {
            Some(TabKind::Search { query, .. }) => query.clone(),
            _ => return,
        };
        let suggested = query
            .trim()
            .strip_prefix("tag:")
            .unwrap_or(query.trim())
            .to_string();
        self.open_search_editor(None, suggested, query, None, None, window, cx);
    }

    fn close_search_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_editor.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    fn submit_search_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.search_editor else {
            return;
        };
        let name = editor.name_input.read(cx).value().trim().to_string();
        let query = editor.query_input.read(cx).value().trim().to_string();
        let group_raw = editor.group_input.read(cx).value().trim().to_string();
        if name.is_empty() || query.is_empty() {
            self.show_toast("Name and query are required".to_string(), true, cx);
            return;
        }
        let old_name = editor.old_name.clone();
        let cfg = AppConfig::global(cx);
        // The editor has no key field: keep the one set in config.toml.
        let key = old_name.as_deref().and_then(|old| {
            cfg.searches
                .iter()
                .find(|s| s.name == old)
                .and_then(|s| s.key.clone())
        });
        let entry = SavedSearch {
            name: name.clone(),
            query,
            icon: editor.selected_icon.clone(),
            group: if group_raw.is_empty() {
                None
            } else {
                Some(group_raw)
            },
            key,
        };
        let path = cfg.path.clone();
        let seed = if cfg.searches.is_empty() {
            cfg.effective_searches()
        } else {
            Vec::new()
        };

        match config::upsert_saved_search_on_disk(&path, old_name.as_deref(), &entry, &seed) {
            Ok(()) => {
                self.search_editor = None;
                self.reload_config_and_notify(cx);
                self.restore_focus(window, cx);
                self.show_toast(format!("Saved search \"{name}\""), false, cx);
            }
            Err(err) => {
                self.show_toast(format!("Could not save search: {err:#}"), true, cx);
            }
        }
    }

    fn delete_saved_search(&mut self, name: &str, cx: &mut Context<Self>) {
        let cfg = AppConfig::global(cx);
        let path = cfg.path.clone();
        let seed = if cfg.searches.is_empty() {
            cfg.effective_searches()
        } else {
            Vec::new()
        };
        match config::delete_saved_search_on_disk(&path, name, &seed) {
            Ok(()) => {
                self.reload_config_and_notify(cx);
                self.show_toast(format!("Deleted search \"{name}\""), false, cx);
            }
            Err(err) => {
                self.show_toast(format!("Could not delete search: {err:#}"), true, cx);
            }
        }
    }

    fn reorder_saved_searches(&mut self, ordered_names: &[String], cx: &mut Context<Self>) {
        let cfg = AppConfig::global(cx);
        let path = cfg.path.clone();
        let seed = if cfg.searches.is_empty() {
            cfg.effective_searches()
        } else {
            Vec::new()
        };
        match config::reorder_saved_searches_on_disk(&path, ordered_names, &seed) {
            Ok(()) => {
                self.reload_config_and_notify(cx);
            }
            Err(err) => {
                self.show_toast(format!("Could not reorder searches: {err:#}"), true, cx);
            }
        }
    }

    fn toggle_perf(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let show = !perf::shown(cx);
        cx.update_global::<AppConfig, _>(|c, _| c.show_perf = show);
        let path = AppConfig::global(cx).path.clone();
        if let Err(err) = config::set_display_bool_on_disk(&path, "show-perf", show) {
            self.show_toast(format!("Could not save show-perf: {err:#}"), true, cx);
        } else {
            self.config_stamp = config_file_stamp(&path);
        }
        window.refresh();
    }

    fn persist_display_width(&mut self, key: &str, width_px: u32, cx: &mut Context<Self>) {
        let path = AppConfig::global(cx).path.clone();
        if let Err(err) = config::set_display_u32_on_disk(&path, key, width_px) {
            self.show_toast(format!("Could not save layout width: {err:#}"), true, cx);
        } else {
            self.config_stamp = config_file_stamp(&path);
        }
        for tab in &self.tabs {
            if let TabKind::Search { view, .. } = &tab.kind {
                view.update(cx, |_, cx| cx.notify());
            }
        }
        self.sidebar.update(cx, |_, cx| cx.notify());
        cx.notify();
    }

    fn start_or_reset_sidebar_drag(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        if event.click_count >= 2 {
            self.sidebar_drag = None;
            cx.global_mut::<AppConfig>().sidebar_width_px = DEFAULT_SIDEBAR_WIDTH_PX;
            self.persist_display_width("sidebar-width", DEFAULT_SIDEBAR_WIDTH_PX, cx);
            return;
        }
        let start_w = AppConfig::global(cx).sidebar_width_px;
        self.sidebar_drag = Some((event.position.x, start_w));
        cx.notify();
    }

    fn update_sidebar_drag(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some((start_x, start_w)) = self.sidebar_drag else {
            return;
        };
        if !event.dragging() {
            self.finish_sidebar_drag(cx);
            return;
        }
        let rem_px: f32 = window.rem_size().into();
        let scale = if rem_px > 0.0 { 16.0 / rem_px } else { 1.0 };
        let dx_screen: f32 = (event.position.x - start_x).into();
        let next_w = (start_w as i32 + (dx_screen * scale).round() as i32).clamp(140, 480) as u32;
        if AppConfig::global(cx).sidebar_width_px != next_w {
            cx.global_mut::<AppConfig>().sidebar_width_px = next_w;
            self.sidebar.update(cx, |_, cx| cx.notify());
            cx.notify();
        }
    }

    fn start_or_reset_split_drag(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        if event.click_count >= 2 {
            self.split_drag = None;
            cx.global_mut::<AppConfig>().preview_list_width_px = config::DEFAULT_PREVIEW_LIST_WIDTH_PX;
            self.persist_display_width("preview-list-width", config::DEFAULT_PREVIEW_LIST_WIDTH_PX, cx);
            return;
        }
        let start_w = AppConfig::global(cx).preview_list_width_px;
        self.split_drag = Some((event.position.x, start_w));
        cx.notify();
    }

    fn update_split_drag(&mut self, event: &MouseMoveEvent, window: &Window, cx: &mut Context<Self>) {
        let Some((start_x, start_w)) = self.split_drag else {
            return;
        };
        if !event.dragging() {
            self.finish_split_drag(cx);
            return;
        }
        let rem_px: f32 = window.rem_size().into();
        let scale = if rem_px > 0.0 { 16.0 / rem_px } else { 1.0 };
        let dx_screen: f32 = (event.position.x - start_x).into();
        let next_w = (start_w as i32 + (dx_screen * scale).round() as i32).clamp(280, 1200) as u32;
        if AppConfig::global(cx).preview_list_width_px != next_w {
            cx.global_mut::<AppConfig>().preview_list_width_px = next_w;
            cx.notify();
        }
    }

    fn finish_split_drag(&mut self, cx: &mut Context<Self>) {
        if let Some((_, start_w)) = self.split_drag.take() {
            let final_w = AppConfig::global(cx).preview_list_width_px;
            if final_w != start_w {
                self.persist_display_width("preview-list-width", final_w, cx);
            } else {
                cx.notify();
            }
        }
    }

    /// A search tab's body beside its preview pane, split by a draggable divider.
    fn render_split(
        &self,
        list: &Entity<ThreadListView>,
        preview: &PreviewPane,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The pane with focus underlines its own toolbar (`toolbar::focus_line`).
        let theme = cx.theme();
        let list_w = rems(AppConfig::global(cx).preview_list_width_px as f32 / 16.0);
        let dragging = self.split_drag.is_some();
        let accent = theme.list_active_border;
        let border = theme.border;
        let muted = theme.muted_foreground;
        let divider = div()
            .id("preview-split-handle")
            .group("preview-split-g")
            .relative()
            .w(px(1.0))
            .h_full()
            .flex_shrink_0()
            .bg(if dragging { accent } else { border })
            .child(
                // A wider grab area than the 1px line.
                div()
                    .id("preview-split-grab")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(-4.0))
                    .w(px(9.0))
                    .cursor_col_resize()
                    .group_hover("preview-split-g", move |s| s.bg(accent.opacity(0.35)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.start_or_reset_split_drag(event, cx);
                        }),
                    ),
            );
        let pane: AnyElement = match &preview.shown {
            Some(shown) => shown.view.clone().into_any_element(),
            None => {
                let msg = if preview.load_task.is_some() {
                    "Loading thread…"
                } else {
                    "No thread selected"
                };
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(muted)
                    .child(msg)
                    .into_any_element()
            }
        };
        div()
            .flex_1()
            .min_h_0()
            .size_full()
            .flex()
            .flex_row()
            // Half the width at most, so a narrow window still has room to read.
            .child(
                div()
                    .w(list_w)
                    .max_w(relative(0.5))
                    .flex_shrink_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(div().flex_1().min_h_0().child(list.clone())),
            )
            .child(divider)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(div().flex_1().min_h_0().child(pane)),
            )
            .into_any_element()
    }

    fn finish_sidebar_drag(&mut self, cx: &mut Context<Self>) {
        if let Some((_, start_w)) = self.sidebar_drag.take() {
            let final_w = AppConfig::global(cx).sidebar_width_px;
            if final_w != start_w {
                self.persist_display_width("sidebar-width", final_w, cx);
            } else {
                cx.notify();
            }
        }
    }

    fn request_delete_saved_search(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.help_open = false;
        self.undo_confirm_open = false;
        self.tag_prompt = None;
        self.search_editor = None;
        self.context_menu = None;
        self.bulk_confirm = None;
        self.attachment_confirm = None;
        self.attachment_modal = None;
        self.delete_confirm_target = Some(name);
        window.focus(&self.delete_confirm_focus, cx);
        cx.notify();
    }

    fn close_delete_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.delete_confirm_target.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    fn confirm_delete_saved_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(name) = self.delete_confirm_target.take() {
            self.delete_saved_search(&name, cx);
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    fn open_sidebar_context_menu(
        &mut self,
        target: &SidebarMenuTarget,
        position: Point<Pixels>,
        collapsed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.help_open = false;
        self.undo_confirm_open = false;
        self.tag_prompt = None;
        self.search_editor = None;
        self.delete_confirm_target = None;
        self.bulk_confirm = None;
        self.attachment_confirm = None;
        self.attachment_modal = None;

        let sidebar_toggle_item = ContextMenuEntry::Item {
            icon: if collapsed {
                "panel-left-open"
            } else {
                "panel-left-close"
            },
            label: if collapsed {
                "Expand sidebar".to_string()
            } else {
                "Collapse sidebar".to_string()
            },
            shortcut: Some("B".into()),
            enabled: true,
            action: ContextMenuAction::ToggleSidebar,
        };

        let (header, entries) = match target {
            SidebarMenuTarget::Entry {
                entry,
                can_move_up,
                can_move_down,
            } => (
                Some(entry.name.clone()),
                vec![
                    ContextMenuEntry::Item {
                        icon: "list-filter",
                        label: "Open".to_string(),
                        shortcut: Some("Enter".into()),
                        enabled: true,
                        action: ContextMenuAction::OpenSearch {
                            query: entry.query.clone(),
                            new_tab: false,
                        },
                    },
                    ContextMenuEntry::Item {
                        icon: "square-arrow-out-up-right",
                        label: "Open in new tab".to_string(),
                        shortcut: None,
                        enabled: true,
                        action: ContextMenuAction::OpenSearch {
                            query: entry.query.clone(),
                            new_tab: true,
                        },
                    },
                    ContextMenuEntry::Separator,
                    ContextMenuEntry::Item {
                        icon: "pencil",
                        label: "Edit…".to_string(),
                        shortcut: Some("E".into()),
                        enabled: true,
                        action: ContextMenuAction::EditSearch(entry.clone()),
                    },
                    ContextMenuEntry::Item {
                        icon: "trash",
                        label: "Delete…".to_string(),
                        shortcut: Some("D".into()),
                        enabled: true,
                        action: ContextMenuAction::RequestDeleteSearch(entry.name.clone()),
                    },
                    ContextMenuEntry::Item {
                        icon: "arrow-up",
                        label: "Move up".to_string(),
                        shortcut: Some("K".into()),
                        enabled: *can_move_up,
                        action: ContextMenuAction::MoveEntry {
                            name: entry.name.clone(),
                            delta: -1,
                        },
                    },
                    ContextMenuEntry::Item {
                        icon: "arrow-down",
                        label: "Move down".to_string(),
                        shortcut: Some("J".into()),
                        enabled: *can_move_down,
                        action: ContextMenuAction::MoveEntry {
                            name: entry.name.clone(),
                            delta: 1,
                        },
                    },
                    ContextMenuEntry::Separator,
                    ContextMenuEntry::Item {
                        icon: "copy",
                        label: "Copy query".to_string(),
                        shortcut: None,
                        enabled: true,
                        action: ContextMenuAction::CopyQuery(entry.query.clone()),
                    },
                    ContextMenuEntry::Separator,
                    ContextMenuEntry::Item {
                        icon: "plus",
                        label: "New saved search…".to_string(),
                        shortcut: None,
                        enabled: true,
                        action: ContextMenuAction::NewSearch {
                            group: entry.group.clone(),
                        },
                    },
                    sidebar_toggle_item,
                ],
            ),
            SidebarMenuTarget::Group {
                name,
                is_collapsed,
                can_move_up,
                can_move_down,
            } => (
                Some(name.clone()),
                vec![
                    ContextMenuEntry::Item {
                        icon: if *is_collapsed {
                            "chevron-right"
                        } else {
                            "chevron-down"
                        },
                        label: if *is_collapsed {
                            "Expand group".to_string()
                        } else {
                            "Collapse group".to_string()
                        },
                        shortcut: Some("Enter".into()),
                        enabled: true,
                        action: ContextMenuAction::ToggleGroup(name.clone()),
                    },
                    ContextMenuEntry::Item {
                        icon: "plus",
                        label: format!("New search in \"{name}\"…"),
                        shortcut: None,
                        enabled: true,
                        action: ContextMenuAction::NewSearch {
                            group: Some(name.clone()),
                        },
                    },
                    ContextMenuEntry::Separator,
                    ContextMenuEntry::Item {
                        icon: "arrow-up",
                        label: "Move group up".to_string(),
                        shortcut: Some("K".into()),
                        enabled: *can_move_up,
                        action: ContextMenuAction::MoveGroup {
                            name: name.clone(),
                            delta: -1,
                        },
                    },
                    ContextMenuEntry::Item {
                        icon: "arrow-down",
                        label: "Move group down".to_string(),
                        shortcut: Some("J".into()),
                        enabled: *can_move_down,
                        action: ContextMenuAction::MoveGroup {
                            name: name.clone(),
                            delta: 1,
                        },
                    },
                    ContextMenuEntry::Separator,
                    sidebar_toggle_item,
                ],
            ),
            SidebarMenuTarget::Empty => (
                Some("Saved Searches".to_string()),
                vec![
                    ContextMenuEntry::Item {
                        icon: "plus",
                        label: "New saved search…".to_string(),
                        shortcut: Some("a".into()),
                        enabled: true,
                        action: ContextMenuAction::NewSearch { group: None },
                    },
                    sidebar_toggle_item,
                ],
            ),
        };

        let selected = entries
            .iter()
            .position(|e| matches!(e, ContextMenuEntry::Item { enabled: true, .. }))
            .unwrap_or(0);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.context_menu = Some(ContextMenuState {
            position,
            header,
            entries,
            selected,
            focus,
        });
        cx.notify();
    }

    /// Open a menu (closing the other overlays), its first enabled item chosen.
    fn show_context_menu(
        &mut self,
        position: Point<Pixels>,
        header: Option<String>,
        entries: Vec<ContextMenuEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.help_open = false;
        self.undo_confirm_open = false;
        self.tag_prompt = None;
        self.search_editor = None;
        self.delete_confirm_target = None;
        self.bulk_confirm = None;
        self.attachment_confirm = None;
        let selected = entries
            .iter()
            .position(|e| matches!(e, ContextMenuEntry::Item { enabled: true, .. }))
            .unwrap_or(0);
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.context_menu = Some(ContextMenuState {
            position,
            header,
            entries,
            selected,
            focus,
        });
        cx.notify();
    }

    /// A menu a view asked for (thread list rows, ...).
    fn open_requested_menu(&mut self, req: &MenuRequest, window: &mut Window, cx: &mut Context<Self>) {
        let entries = req
            .items
            .iter()
            .map(|it| match it {
                MenuItem::Item {
                    icon,
                    label,
                    shortcut,
                    enabled,
                    run,
                } => ContextMenuEntry::Item {
                    icon,
                    label: label.clone(),
                    shortcut: shortcut.clone(),
                    enabled: *enabled,
                    action: ContextMenuAction::Run(run.clone()),
                },
                MenuItem::Separator => ContextMenuEntry::Separator,
            })
            .collect();
        self.show_context_menu(req.position, req.header.clone(), entries, window, cx);
    }

    /// Right-click on a tab.
    fn open_tab_context_menu(
        &mut self,
        ix: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(ix) else {
            return;
        };
        let (id, n) = (tab.id, self.tabs.len());
        let key = |action: &dyn Action| menu::shortcut(window, action, None);
        let item = |icon, label: &str, shortcut, enabled, action| ContextMenuEntry::Item {
            icon,
            label: label.to_string(),
            shortcut,
            enabled,
            action,
        };
        let mut entries = vec![
            item("x", "Close tab", key(&CloseTab), n > 1, ContextMenuAction::CloseTab(id)),
            item(
                "copy-x",
                "Close other tabs",
                None,
                n > 1,
                ContextMenuAction::CloseOtherTabs { keep: id, right_only: false },
            ),
            item(
                "arrow-right-to-line",
                "Close tabs to the right",
                None,
                ix + 1 < n,
                ContextMenuAction::CloseOtherTabs { keep: id, right_only: true },
            ),
            ContextMenuEntry::Separator,
        ];
        match &tab.kind {
            TabKind::Search { query, .. } => entries.push(item(
                "copy",
                "Copy query",
                None,
                true,
                ContextMenuAction::Copy { text: query.clone(), what: "query" },
            )),
            TabKind::Thread { thread_id, subject, .. } => {
                entries.push(item(
                    "copy",
                    "Copy subject",
                    None,
                    true,
                    ContextMenuAction::Copy { text: subject.clone(), what: "subject" },
                ));
                // As a query: ready for notmuch or the search prompt.
                entries.push(item(
                    "fingerprint-pattern",
                    "Copy thread query",
                    None,
                    true,
                    ContextMenuAction::Copy { text: format!("thread:{thread_id}"), what: "query" },
                ));
            }
            TabKind::Compose { title, .. } => entries.push(item(
                "copy",
                "Copy subject",
                None,
                true,
                ContextMenuAction::Copy { text: title.clone(), what: "subject" },
            )),
        }
        entries.push(item("plus", "New search tab", key(&NewSearchTab), true, ContextMenuAction::NewSearchTab));
        entries.push(item("square-pen", "New message", key(&ComposeNew), true, ContextMenuAction::ComposeNew));
        let header = Some(tab.label());
        self.show_context_menu(position, header, entries, window, cx);
    }

    /// Close the tabs other than `keep` (right of it only, with `right_only`).
    /// Compose tabs stay: they may hold unsaved text.
    fn close_other_tabs(&mut self, keep: u64, right_only: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.tabs.iter().position(|t| t.id == keep) else {
            return;
        };
        let doomed: Vec<u64> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(i, t)| {
                t.id != keep && (!right_only || *i > at) && !matches!(t.kind, TabKind::Compose { .. })
            })
            .map(|(_, t)| t.id)
            .collect();
        for id in doomed {
            self.force_close_tab_by_id(id, window, cx);
        }
        if let Some(ix) = self.tabs.iter().position(|t| t.id == keep) {
            if ix != self.active_tab {
                self.select_tab(ix, window, cx);
            } else {
                self.focus_active_tab(window, cx);
            }
        }
        cx.notify();
    }

    fn close_context_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.context_menu.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    fn step_context_menu(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(menu) = &mut self.context_menu else {
            return;
        };
        let len = menu.entries.len();
        if len == 0 {
            return;
        }
        let mut idx = menu.selected;
        for _ in 0..len {
            idx = ((idx as isize + delta).rem_euclid(len as isize)) as usize;
            if matches!(
                menu.entries.get(idx),
                Some(ContextMenuEntry::Item { enabled: true, .. })
            ) {
                menu.selected = idx;
                cx.notify();
                return;
            }
        }
    }

    fn activate_context_menu_item(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let action = match self.context_menu.as_ref().and_then(|m| m.entries.get(ix)) {
            Some(ContextMenuEntry::Item {
                enabled: true,
                action,
                ..
            }) => action.clone(),
            _ => return,
        };
        self.context_menu = None;
        self.execute_context_menu_action(action, window, cx);
    }

    fn execute_context_menu_action(
        &mut self,
        action: ContextMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            ContextMenuAction::OpenSearch { query, new_tab } => {
                self.open_saved_search(query, new_tab, window, cx);
            }
            ContextMenuAction::EditSearch(entry) => {
                self.open_search_editor(
                    Some(entry.name.clone()),
                    entry.name,
                    entry.query,
                    entry.icon,
                    entry.group,
                    window,
                    cx,
                );
            }
            ContextMenuAction::RequestDeleteSearch(name) => {
                self.request_delete_saved_search(name, window, cx);
            }
            ContextMenuAction::MoveEntry { name, delta } => {
                let reordered = self.sidebar.read(cx).plan_move_entry(&name, delta);
                if let Some(names) = reordered {
                    self.reorder_saved_searches(&names, cx);
                }
                self.restore_focus(window, cx);
            }
            ContextMenuAction::CopyQuery(query) => {
                cx.write_to_clipboard(ClipboardItem::new_string(query.clone()));
                self.show_toast(format!("Copied query: {query}"), false, cx);
                self.restore_focus(window, cx);
            }
            ContextMenuAction::ToggleGroup(name) => {
                self.sidebar
                    .update(cx, |s, cx| s.toggle_group_by_name(&name, cx));
                self.restore_focus(window, cx);
            }
            ContextMenuAction::MoveGroup { name, delta } => {
                let reordered = self.sidebar.read(cx).plan_move_group(&name, delta);
                if let Some(names) = reordered {
                    self.reorder_saved_searches(&names, cx);
                }
                self.restore_focus(window, cx);
            }
            ContextMenuAction::NewSearch { group } => {
                self.open_search_editor(None, String::new(), String::new(), None, group, window, cx);
            }
            ContextMenuAction::ToggleSidebar => {
                self.sidebar
                    .update(cx, |s, cx| s.toggle_collapsed(window, cx));
                self.restore_focus(window, cx);
            }
            ContextMenuAction::Attachment {
                message_path,
                index,
                name,
                op,
            } => {
                self.restore_focus(window, cx);
                self.handle_attachment_op(message_path, index, name, op, window, cx);
            }
            ContextMenuAction::Run(run) => {
                self.restore_focus(window, cx);
                (run.0)(window, cx);
            }
            ContextMenuAction::CloseTab(id) => {
                self.restore_focus(window, cx);
                self.close_tab_by_id(id, window, cx);
            }
            ContextMenuAction::CloseOtherTabs { keep, right_only } => {
                self.close_other_tabs(keep, right_only, window, cx);
            }
            ContextMenuAction::Copy { text, what } => {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                self.show_toast(format!("Copied {what}: {text}"), false, cx);
                self.restore_focus(window, cx);
            }
            ContextMenuAction::NewSearchTab => {
                let q = self.default_new_tab_query(cx);
                self.open_search_tab(q, true, window, cx);
            }
            ContextMenuAction::ComposeNew => {
                self.open_compose_tab(ComposeStart::New, window, cx);
            }
        }
        cx.notify();
    }

    fn handle_attachment_op(
        &mut self,
        message_path: PathBuf,
        index: usize,
        name: String,
        op: AttachmentOp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match op {
            AttachmentOp::Preview => {
                self.preview_attachment(message_path, index, window, cx);
            }
            AttachmentOp::Open => {
                self.open_attachment(message_path, index, false, window, cx);
            }
            AttachmentOp::Save => {
                let save_dir = match attachments::resolve_save_dir(AppConfig::global(cx)) {
                    Ok(dir) => dir,
                    Err(err) => {
                        self.show_toast(format!("Attachment error: {err:#}"), true, cx);
                        return;
                    }
                };
                cx.spawn(async move |this, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move {
                            attachments::save_attachment(&message_path, index, &save_dir)
                        })
                        .await;
                    let _ = this.update(cx, |this, cx| match res {
                        Ok(dest) => {
                            this.show_toast(format!("Saved {}", dest.display()), false, cx);
                        }
                        Err(err) => {
                            this.show_toast(format!("Attachment error: {err:#}"), true, cx);
                        }
                    });
                })
                .detach();
            }
            AttachmentOp::SaveAs => {
                let save_dir = match attachments::resolve_save_dir(AppConfig::global(cx)) {
                    Ok(dir) => dir,
                    Err(err) => {
                        self.show_toast(format!("Attachment error: {err:#}"), true, cx);
                        return;
                    }
                };
                let suggested = if name.is_empty() {
                    "attachment".to_string()
                } else {
                    attachments::safe_name(&name)
                };
                let _ = std::fs::create_dir_all(&save_dir);
                let prompt_rx = cx.prompt_for_new_path(&save_dir, Some(&suggested));
                cx.spawn(async move |this, cx| {
                    let picked = match prompt_rx.await {
                        Ok(Ok(Some(path))) => path,
                        Ok(Ok(None)) => return,
                        Ok(Err(err)) => {
                            let _ = this.update(cx, |this, cx| {
                                this.show_toast(
                                    format!("Save dialog error: {err:#}"),
                                    true,
                                    cx,
                                );
                            });
                            return;
                        }
                        Err(_) => return,
                    };
                    let res = cx
                        .background_executor()
                        .spawn(async move {
                            let (_, _, bytes) =
                                attachments::load_attachment_bytes(&message_path, index)?;
                            std::fs::write(&picked, &bytes)?;
                            Ok::<PathBuf, anyhow::Error>(picked)
                        })
                        .await;
                    let _ = this.update(cx, |this, cx| match res {
                        Ok(dest) => {
                            this.show_toast(format!("Saved {}", dest.display()), false, cx);
                        }
                        Err(err) => {
                            this.show_toast(format!("Attachment error: {err:#}"), true, cx);
                        }
                    });
                })
                .detach();
            }
            AttachmentOp::SaveAll => {
                let save_dir = match attachments::resolve_save_dir(AppConfig::global(cx)) {
                    Ok(dir) => dir,
                    Err(err) => {
                        self.show_toast(format!("Attachment error: {err:#}"), true, cx);
                        return;
                    }
                };
                let dir_display = save_dir.display().to_string();
                cx.spawn(async move |this, cx| {
                    let res = cx
                        .background_executor()
                        .spawn(async move {
                            attachments::save_all_attachments(&message_path, &save_dir)
                        })
                        .await;
                    let _ = this.update(cx, |this, cx| match res {
                        Ok(paths) if paths.is_empty() => {
                            this.show_toast("No attachments to save".to_string(), false, cx);
                        }
                        Ok(paths) if paths.len() == 1 => {
                            this.show_toast(format!("Saved {}", paths[0].display()), false, cx);
                        }
                        Ok(paths) => {
                            this.show_toast(
                                format!("Saved {} attachments to {dir_display}", paths.len()),
                                false,
                                cx,
                            );
                        }
                        Err(err) => {
                            this.show_toast(format!("Attachment error: {err:#}"), true, cx);
                        }
                    });
                })
                .detach();
            }
        }
    }

    fn open_attachment(
        &mut self,
        message_path: PathBuf,
        index: usize,
        confirmed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path_for_confirm = message_path.clone();
        cx.spawn_in(window, async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    attachments::prepare_open_attachment(&message_path, index, confirmed)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match res {
                Ok(OpenOutcome::Ready { name, path }) => {
                    cx.open_with_system(&path);
                    this.show_toast(format!("Opened {name}"), false, cx);
                }
                Ok(OpenOutcome::Risky { name, reason }) => {
                    this.open_attachment_confirm(
                        AttachmentConfirmState {
                            message_path: path_for_confirm,
                            index,
                            name,
                            reason,
                        },
                        window,
                        cx,
                    );
                }
                Err(err) => {
                    this.show_toast(format!("Attachment error: {err:#}"), true, cx);
                }
            });
        })
        .detach();
    }

    fn open_attachment_modal(
        &mut self,
        message_path: PathBuf,
        from: String,
        items: Vec<AttachmentMeta>,
        error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.help_open = false;
        self.undo_confirm_open = false;
        self.tag_prompt = None;
        self.search_editor = None;
        self.context_menu = None;
        self.delete_confirm_target = None;
        self.bulk_confirm = None;
        self.attachment_confirm = None;

        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        self.attachment_modal = Some(AttachmentModalState {
            message_path,
            from,
            items,
            cursor: 0,
            error,
            focus_handle,
        });
        cx.notify();
    }

    fn open_lightbox(
        &mut self,
        message_path: PathBuf,
        items: Vec<AttachmentMeta>,
        cursor: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty() {
            return;
        }
        self.close_lightbox(window, cx);
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        self.lightbox = Some(LightboxState {
            message_path,
            cursor: cursor.min(items.len() - 1),
            items,
            image: None,
            generation: 0,
            focus_handle,
            zoom: None,
            pan: (0.0, 0.0),
            drag: None,
            stage: Rc::new(Cell::new(Bounds::default())),
        });
        self.load_lightbox_image(window, cx);
    }

    /// The lightbox at attachment `index` of a message, stepping through
    /// its images (listed in the background: the message is parsed again).
    fn preview_attachment(
        &mut self,
        message_path: PathBuf,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let path = message_path.clone();
            let listed = cx
                .background_executor()
                .spawn(async move { attachments::list_attachments_from_file(&path) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let items: Vec<AttachmentMeta> = match listed {
                    Ok(all) => all.into_iter().filter(attachments::wants_thumbnail).collect(),
                    Err(err) => {
                        this.show_toast(format!("Attachment error: {err:#}"), true, cx);
                        return;
                    }
                };
                match items.iter().position(|a| a.index == index) {
                    Some(at) => this.open_lightbox(message_path, items, at, window, cx),
                    None => this.show_toast("Not an image this viewer can show".into(), true, cx),
                }
            });
        })
        .detach();
    }

    /// Decode the lightbox's current image in the background (freeing the
    /// one shown before).
    fn load_lightbox_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(lb) = &mut self.lightbox else {
            return;
        };
        if let Some(Ok(old)) = lb.image.take() {
            let _ = window.drop_image(old);
        }
        lb.generation += 1;
        lb.zoom = None;
        lb.pan = (0.0, 0.0);
        lb.drag = None;
        let generation = lb.generation;
        let path = lb.message_path.clone();
        let index = lb.items[lb.cursor].index;
        cx.spawn(async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move { attachments::preview(&path, index) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let Some(lb) = &mut this.lightbox else {
                    return;
                };
                if lb.generation != generation {
                    return;
                }
                lb.image = Some(decoded.map(|img| {
                    Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(img)]))
                }));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn step_lightbox(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(lb) = &mut self.lightbox else {
            return;
        };
        let n = lb.items.len() as isize;
        // Wraps around: past the last comes the first.
        let next = (lb.cursor as isize + delta).rem_euclid(n) as usize;
        if next != lb.cursor {
            lb.cursor = next;
            self.load_lightbox_image(window, cx);
        }
    }

    fn close_lightbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(lb) = self.lightbox.take() {
            if let Some(Ok(img)) = lb.image {
                let _ = window.drop_image(img);
            }
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    /// Zoom the lightbox image to `pick(current scale, fit scale)`, keeping the
    /// point under `anchor` (a window position; the middle without one) in
    /// place. A scale at or under the fit fits the image again.
    fn zoom_lightbox(
        &mut self,
        anchor: Option<Point<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
        pick: impl FnOnce(f32, f32) -> f32,
    ) {
        let Some(lb) = &mut self.lightbox else {
            return;
        };
        let Some(g) = LightboxGeometry::of(lb, window) else {
            return;
        };
        let old = g.scale(lb.zoom);
        let new = pick(old, g.fit).min(LIGHTBOX_MAX_ZOOM.max(g.fit));
        if new <= g.fit * 1.001 {
            lb.zoom = None;
            lb.pan = (0.0, 0.0);
        } else {
            let anchor = anchor.map_or((0.0, 0.0), |p| {
                let middle = lb.stage.get().center();
                (f32::from(p.x - middle.x), f32::from(p.y - middle.y))
            });
            lb.zoom = Some(new);
            lb.pan = g.clamp_pan(new, pan_about(lb.pan, anchor, old, new));
        }
        cx.notify();
    }

    /// Fit ↔ 1:1 (or twice the size, for an image that already fits at 1:1).
    fn toggle_lightbox_zoom(
        &mut self,
        anchor: Option<Point<Pixels>>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let zoomed = self.lightbox.as_ref().is_some_and(|lb| lb.zoom.is_some());
        self.zoom_lightbox(anchor, window, cx, |_, fit| {
            if zoomed {
                fit
            } else if fit < 1.0 {
                1.0
            } else {
                2.0
            }
        });
    }

    /// Move the zoomed lightbox image to `to` px from the middle.
    fn pan_lightbox(&mut self, to: (f32, f32), window: &Window, cx: &mut Context<Self>) {
        let Some(lb) = &mut self.lightbox else {
            return;
        };
        let Some(g) = LightboxGeometry::of(lb, window) else {
            return;
        };
        let pan = g.clamp_pan(g.scale(lb.zoom), to);
        if pan != lb.pan {
            lb.pan = pan;
            cx.notify();
        }
    }

    /// Open or save the lightbox's current image.
    fn lightbox_op(&mut self, op: AttachmentOp, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.lightbox.as_ref().map(|lb| {
            let att = &lb.items[lb.cursor];
            (lb.message_path.clone(), att.index, att.name.clone())
        });
        if let Some((path, index, name)) = target {
            self.handle_attachment_op(path, index, name, op, window, cx);
        }
    }

    fn close_attachment_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.attachment_modal.take().is_some() {
            self.focus_active_tab(window, cx);
            cx.notify();
        }
    }

    fn step_attachment_modal(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(modal) = &mut self.attachment_modal else {
            return;
        };
        if modal.items.is_empty() {
            return;
        }
        let max = (modal.items.len() - 1) as isize;
        let next = (modal.cursor as isize + delta).clamp(0, max) as usize;
        if next != modal.cursor {
            modal.cursor = next;
            cx.notify();
        }
    }

    fn select_attachment_modal(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(modal) = &mut self.attachment_modal else {
            return;
        };
        if index < modal.items.len() {
            modal.cursor = index;
            cx.notify();
        }
    }

    fn trigger_attachment_modal_op(
        &mut self,
        index: usize,
        op: AttachmentOp,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.attachment_modal.as_ref().and_then(|m| {
            m.items
                .get(index)
                .map(|att| (m.message_path.clone(), att.index, att.name.clone()))
        });
        if let Some((path, att_index, name)) = target {
            self.handle_attachment_op(path, att_index, name, op, window, cx);
        }
    }

    fn trigger_attachment_modal_save_all(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = self.attachment_modal.as_ref().and_then(|m| {
            if m.items.is_empty() {
                None
            } else {
                Some(m.message_path.clone())
            }
        });
        if let Some(message_path) = path {
            self.close_attachment_modal(window, cx);
            self.handle_attachment_op(
                message_path,
                0,
                String::new(),
                AttachmentOp::SaveAll,
                window,
                cx,
            );
        }
    }

    fn open_attachment_confirm(
        &mut self,
        state: AttachmentConfirmState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.help_open = false;
        self.undo_confirm_open = false;
        self.tag_prompt = None;
        self.search_editor = None;
        self.context_menu = None;
        self.delete_confirm_target = None;
        self.bulk_confirm = None;
        self.attachment_confirm = Some(state);
        window.focus(&self.attachment_confirm_focus, cx);
        cx.notify();
    }

    fn close_attachment_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.attachment_confirm.take().is_some() {
            self.restore_focus(window, cx);
            cx.notify();
        }
    }

    fn confirm_risky_attachment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.attachment_confirm.take() else {
            return;
        };
        self.restore_focus(window, cx);
        self.open_attachment(state.message_path, state.index, true, window, cx);
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn open_attachment_context_menu(
        &mut self,
        message_path: PathBuf,
        index: usize,
        name: String,
        previewable: bool,
        total_count: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.help_open = false;
        self.undo_confirm_open = false;
        self.tag_prompt = None;
        self.search_editor = None;
        self.delete_confirm_target = None;
        self.bulk_confirm = None;
        self.attachment_confirm = None;

        let mut entries = Vec::new();
        if previewable {
            entries.push(ContextMenuEntry::Item {
                icon: "eye",
                label: "Preview".to_string(),
                shortcut: Some("v".into()),
                enabled: true,
                action: ContextMenuAction::Attachment {
                    message_path: message_path.clone(),
                    index,
                    name: name.clone(),
                    op: AttachmentOp::Preview,
                },
            });
        }
        entries.extend([
            ContextMenuEntry::Item {
                icon: "external-link",
                label: "Open".to_string(),
                shortcut: Some("Enter".into()),
                enabled: true,
                action: ContextMenuAction::Attachment {
                    message_path: message_path.clone(),
                    index,
                    name: name.clone(),
                    op: AttachmentOp::Open,
                },
            },
            ContextMenuEntry::Item {
                icon: "download",
                label: "Save".to_string(),
                shortcut: Some("s".into()),
                enabled: true,
                action: ContextMenuAction::Attachment {
                    message_path: message_path.clone(),
                    index,
                    name: name.clone(),
                    op: AttachmentOp::Save,
                },
            },
            ContextMenuEntry::Item {
                icon: "save",
                label: "Save as…".to_string(),
                shortcut: Some("a".into()),
                enabled: true,
                action: ContextMenuAction::Attachment {
                    message_path: message_path.clone(),
                    index,
                    name: name.clone(),
                    op: AttachmentOp::SaveAs,
                },
            },
        ]);

        if total_count > 1 {
            entries.push(ContextMenuEntry::Separator);
            entries.push(ContextMenuEntry::Item {
                icon: "download",
                label: format!("Save all ({total_count})"),
                shortcut: Some("S".into()),
                enabled: true,
                action: ContextMenuAction::Attachment {
                    message_path,
                    index: 0,
                    name: String::new(),
                    op: AttachmentOp::SaveAll,
                },
            });
        }

        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.context_menu = Some(ContextMenuState {
            position,
            header: Some(name),
            entries,
            selected: 0,
            focus,
        });
        cx.notify();
    }

    fn change_zoom(&mut self, delta: Option<f32>, window: &mut Window, cx: &mut Context<Self>) {
        let changed = match delta {
            Some(d) => AppZoom::step(d, window, cx),
            None => AppZoom::reset(window, cx),
        };
        if changed {
            self.notify_lists_and_compose(cx);
            for view in self.thread_views() {
                view.update(cx, |t, cx| t.on_zoom_changed(cx));
            }
            cx.notify();
        }
    }

    fn render_tab_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let can_close = self.tabs.len() > 1;
        // Elevated borderless tabs (Ghostty / Chrome style): active tab matches
        // `theme.secondary` (the query bar / thread header directly below) and
        // rises out of a subtly recessed bar strip with no border lines.
        let bg_active = theme.secondary;
        let bg_bar = Hsla {
            l: if theme.is_dark() {
                (bg_active.l - 0.045).max(0.02)
            } else {
                (bg_active.l - 0.06).max(0.0)
            },
            ..bg_active
        };
        let bg_inactive_hover = Hsla {
            a: 0.55,
            ..bg_active
        };
        let fg = theme.foreground;
        let muted_fg = theme.muted_foreground;

        let mut tabs_row = div()
            .id("workspace-tab-strip")
            .flex()
            .flex_row()
            .items_end()
            .gap_1()
            .overflow_x_scroll();

        for (ix, tab) in self.tabs.iter().enumerate() {
            let active = ix == self.active_tab;
            let tab_id = tab.id;
            let raw_title = tab.label();
            let (title, tab_icon): (String, AnyElement) = if tab.is_search() {
                let matched = AppConfig::global(cx)
                    .effective_searches()
                    .into_iter()
                    .find(|s| s.query.trim() == raw_title.trim());
                let (display_name, icon_name) = match matched {
                    Some(s) => {
                        let ic = effective_search_icon(s.icon.as_deref(), &s.name, &s.query);
                        (s.name, ic)
                    }
                    None => {
                        let ic = if raw_title == "tag:inbox" {
                            "inbox"
                        } else {
                            "search"
                        };
                        (raw_title, ic)
                    }
                };
                (
                    display_name,
                    lucide_icon(icon_name)
                        .size_4()
                        .flex_shrink_0()
                        .text_color(if active { fg } else { muted_fg })
                        .into_any_element(),
                )
            } else if tab.is_compose() {
                (
                    raw_title,
                    lucide_icon("pen-line")
                        .size_4()
                        .flex_shrink_0()
                        .text_color(if active { fg } else { muted_fg })
                        .into_any_element(),
                )
            } else {
                (
                    raw_title,
                    Icon::new(IconName::FileText)
                        .size_4()
                        .flex_shrink_0()
                        .text_color(if active { fg } else { muted_fg })
                        .into_any_element(),
                )
            };
            let group_name: SharedString = format!("tab-group-{tab_id}").into();
            let tab_num = (ix < 9).then(|| (ix + 1).to_string());

            let pill = div()
                .id(("workspace-tab", tab_id as usize))
                .group(group_name.clone())
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3p5()
                .py_2()
                .min_w(rems(10.0))
                .max_w(rems(20.0))
                .flex_shrink_0()
                .rounded_t_lg()
                .bg(if active { bg_active } else { transparent_black() })
                .hover(move |s| {
                    if active {
                        s
                    } else {
                        s.bg(bg_inactive_hover).text_color(fg)
                    }
                })
                .cursor_pointer()
                .text_sm()
                .text_color(if active { fg } else { muted_fg })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        this.select_tab(ix, window, cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, window, cx| {
                        this.close_tab_by_id(tab_id, window, cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_tab_context_menu(ix, event.position, window, cx);
                    }),
                )
                .when_some(tab_num, |el, num| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(muted_fg)
                            .child(num),
                    )
                })
                .child(tab_icon)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_weight(if active {
                            FontWeight::BOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .child(title),
                )
                .when(can_close, |el| {
                    let close_btn = div()
                        .id(("workspace-tab-close", tab_id as usize))
                        .p_0p5()
                        .rounded_sm()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(muted_fg)
                        .hover(move |s| s.text_color(fg))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.close_tab_by_id(tab_id, window, cx);
                        }))
                        .child(Icon::new(IconName::Close).size_3p5());

                    el.child(if active {
                        close_btn
                    } else {
                        close_btn.invisible().group_hover(group_name, |s| s.visible())
                    })
                });

            tabs_row = tabs_row.child(pill);
        }

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .w_full()
            .px_2()
            .pt_1p5()
            .bg(bg_bar)
            .child(tabs_row)
            .child(
                div()
                    .id("new-search-tab")
                    .mb_1()
                    .p_1p5()
                    .rounded_md()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(muted_fg)
                    .hover(move |s| s.bg(bg_inactive_hover).text_color(fg))
                    .cursor_pointer()
                    .tooltip(|window, cx| Tooltip::new("New search tab (Ctrl+t)").build(window, cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        let q = this.default_new_tab_query(cx);
                        this.open_search_tab(q, true, window, cx);
                    }))
                    .child(Icon::new(IconName::Plus).size_4()),
            )
            .child(
                div()
                    .id("new-compose-tab")
                    .mb_1()
                    .p_1p5()
                    .rounded_md()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(muted_fg)
                    .hover(move |s| s.bg(bg_inactive_hover).text_color(fg))
                    .cursor_pointer()
                    .tooltip(|window, cx| Tooltip::new("Compose new message (m)").build(window, cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_compose_tab(ComposeStart::New, window, cx);
                    }))
                    .child(lucide_icon("square-pen").size_4()),
            )
            .child(div().flex_1())
            .child({
                // Preview pane toggle, lit while the pane shows.
                let on = AppConfig::global(cx).preview_pane;
                let accent = theme.primary;
                let tip = if on {
                    "Hide the preview pane (Ctrl+\\)"
                } else {
                    "Show a preview pane beside the list (Ctrl+\\)"
                };
                div()
                    .id("toggle-preview-pane")
                    .mb_1()
                    .p_1p5()
                    .rounded_md()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(if on { accent } else { muted_fg })
                    .when(on, |el| el.bg(bg_inactive_hover))
                    .hover(move |s| s.bg(bg_inactive_hover).text_color(if on { accent } else { fg }))
                    .cursor_pointer()
                    .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_preview(window, cx)))
                    .child(lucide_icon("panel-right").size_4())
            })
    }

    fn render_help_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let filter = self.help_filter_text(cx);
        let mut sections = div().flex().flex_col().gap_4();
        let mut any_match = false;

        // The fixed sections, then the saved searches' keys from the config.
        let search_rows: Vec<(SharedString, SharedString)> =
            keymap::saved_search_keys(AppConfig::global(cx), &[])
                .0
                .into_iter()
                .map(|k| (k.key.into(), format!("Open “{}” ({})", k.name, k.query).into()))
                .collect();
        let mut all: Vec<(SharedString, Vec<(SharedString, SharedString)>)> = HELP_SECTIONS
            .iter()
            .map(|s| {
                let rows = s
                    .entries
                    .iter()
                    .map(|e| (e.keys.into(), e.description.into()))
                    .collect();
                (s.title.into(), rows)
            })
            .collect();
        if !search_rows.is_empty() {
            all.push(("Saved searches".into(), search_rows));
        }

        for (title, rows_all) in all {
            let entries: Vec<_> = rows_all
                .into_iter()
                .filter(|(keys, desc)| keymap::help_entry_matches(&filter, &title, keys, desc))
                .collect();
            if entries.is_empty() {
                continue;
            }
            any_match = true;
            let mut rows = div().flex().flex_col().gap_1();
            for (keys, description) in entries {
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
                                .child(keys),
                        )
                        .child(
                            div()
                                .text_color(theme.muted_foreground)
                                .child(description),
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
                            .child(title),
                    )
                    .child(rows),
            );
        }
        if !any_match {
            sections = sections.child(
                div()
                    .py_4()
                    .text_sm()
                    .text_center()
                    .text_color(theme.muted_foreground)
                    .child(format!("No shortcut matches “{}”", filter.trim())),
            );
        }

        div()
            .id("help-overlay-backdrop")
            .occlude()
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
                            .gap_3()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_base()
                                    .font_weight(FontWeight::BOLD)
                                    .child("Keyboard Shortcuts"),
                            )
                            .child(
                                // Its own key context: q / ? / j typed here are text.
                                div()
                                    .key_context("HelpFilter")
                                    .on_action(cx.listener(|this, _: &HelpFilterEscape, window, cx| {
                                        this.help_filter_escape(window, cx)
                                    }))
                                    .on_action(cx.listener(|this, _: &HelpFilterDone, window, cx| {
                                        window.focus(&this.help_focus, cx)
                                    }))
                                    .flex_1()
                                    .min_w_0()
                                    .when_some(self.help_filter.as_ref(), |el, (input, _)| {
                                        el.child(Input::new(input).small().cleanable(true))
                                    }),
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
                    .child(
                        div()
                            .id("help-overlay-list")
                            .track_focus(&self.help_focus)
                            .key_context("HelpOverlay")
                            .on_action(cx.listener(|this, _: &DismissOverlay, window, cx| {
                                this.close_help(window, cx);
                            }))
                            .on_action(cx.listener(|this, _: &HelpFocusFilter, window, cx| {
                                if let Some((input, _)) = &this.help_filter {
                                    let focus = input.read(cx).focus_handle(cx);
                                    window.focus(&focus, cx);
                                }
                            }))
                            .on_action(cx.listener(|this, _: &HelpScrollDown, _, cx| this.scroll_help(60.0, cx)))
                            .on_action(cx.listener(|this, _: &HelpScrollUp, _, cx| this.scroll_help(-60.0, cx)))
                            .on_action(cx.listener(|this, _: &HelpPageDown, _, cx| this.page_help(1.0, cx)))
                            .on_action(cx.listener(|this, _: &HelpPageUp, _, cx| this.page_help(-1.0, cx)))
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.help_scroll)
                            .child(sections),
                    )
                    .child(
                        div()
                            .pt_2()
                            .border_t_1()
                            .border_color(theme.border)
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(format!("Config: {}", AppConfig::global(cx).path.display())),
                    ),
            )
    }

    fn render_undo_confirm_overlay(
        &self,
        entry: &UndoEntry,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let msg_count = entry.changes.len();
        let mut to_restore: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        let mut to_remove: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
        for ch in &entry.changes {
            for t in &ch.removed {
                to_restore.insert(t.as_str());
            }
            for t in &ch.added {
                to_remove.insert(t.as_str());
            }
        }
        let mut diff_parts = Vec::new();
        for t in to_restore {
            diff_parts.push(format!("+{t}"));
        }
        for t in to_remove {
            diff_parts.push(format!("-{t}"));
        }
        let diff_summary = diff_parts.join(" ");

        div()
            .id("undo-confirm-backdrop")
            .occlude()
            .track_focus(&self.undo_confirm_focus)
            .key_context("ConfirmUndo")
            .on_action(cx.listener(|this, _: &ConfirmOverlay, window, cx| {
                this.confirm_undo_last_tag(window, cx);
            }))
            .on_action(cx.listener(|this, _: &DismissOverlay, window, cx| {
                this.close_undo_confirm(window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_undo_confirm(window, cx);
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
                    .id("undo-confirm-card")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(rems(26.0))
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
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Undo last tag change?"),
                    )
                    .child(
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
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(format!(
                                        "{} ({msg_count} message{})",
                                        entry.label,
                                        if msg_count == 1 { "" } else { "s" }
                                    )),
                            )
                            .when(!diff_summary.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_color(theme.muted_foreground)
                                        .child(format!("Will apply: {diff_summary}")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("undo-confirm-cancel")
                                    .small()
                                    .outline()
                                    .label("Cancel (Esc / n)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_undo_confirm(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("undo-confirm-ok")
                                    .small()
                                    .primary()
                                    .label("Undo (Enter / y)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.confirm_undo_last_tag(window, cx);
                                    })),
                            ),
                    ),
            )
    }

    fn render_tag_prompt_overlay(
        &self,
        prompt: &TagPromptState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let is_dark = theme.is_dark();
        let state = prompt.input.read(cx);
        let raw = state.value().to_string();
        let caret = state.cursor();
        let comp = match &prompt.walk {
            Some(walk) => walk.comp.clone(),
            None => complete_tag_edit(&raw, caret, &prompt.all_tags, prompt.target.current_tags()),
        };
        let is_remove = comp.sign == "-";
        let prefix = if is_remove { "-" } else { "+" };
        let queued_removals: std::collections::HashSet<&str> = raw
            .split_whitespace()
            .filter_map(|w| w.strip_prefix('-'))
            .filter(|t| !t.is_empty())
            .collect();

        let mut current_row = div().flex().flex_row().flex_wrap().gap_1();
        for (ix, tag) in prompt.target.current_tags().iter().enumerate() {
            let (pill_bg, pill_fg) = tag_colors(tag, is_dark, AppConfig::global(cx));
            let queued = queued_removals.contains(tag.as_str());
            let tag_click = tag.clone();
            current_row = current_row.child(
                div()
                    .id(("prompt-cur-tag", ix))
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .bg(pill_bg)
                    .text_color(pill_fg)
                    .text_xs()
                    .cursor_pointer()
                    .when(queued, |mut el| {
                        el.text_style().strikethrough = Some(StrikethroughStyle {
                            thickness: px(1.5),
                            ..Default::default()
                        });
                        el.opacity(0.45)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.toggle_tag_prompt_remove(&tag_click, window, cx);
                        }),
                    )
                    .child(if queued {
                        format!("-{tag}")
                    } else {
                        format!("{tag} ×")
                    }),
            );
        }

        let total_candidates = comp.candidates.len();
        let shown_count = Self::tag_prompt_shown_count(&comp.candidates);
        let shown: Vec<String> = comp.candidates.into_iter().take(shown_count).collect();
        let sel_ix = prompt.walk.as_ref().and_then(|w| w.sel);
        let highlight_color = if is_remove {
            theme.danger
        } else {
            theme.list_active_border
        };

        let mut suggestions_row = div()
            .h(rems(6.0))
            .overflow_hidden()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_start()
            .content_start()
            .gap_1p5();

        if shown.is_empty() {
            suggestions_row = suggestions_row.child(
                div()
                    .py_0p5()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if prompt.all_tags.is_empty() {
                        "Loading tags…"
                    } else {
                        "No matching tags"
                    }),
            );
        } else {
            for (ix, tag) in shown.iter().enumerate() {
                let (pill_bg, pill_fg) = tag_colors(tag, is_dark, AppConfig::global(cx));
                let is_sel = sel_ix == Some(ix);
                let label = format!("{prefix}{tag}");
                suggestions_row = suggestions_row.child(
                    div()
                        .id(("prompt-sug-tag", ix))
                        .px_1p5()
                        .py_0p5()
                        .rounded_sm()
                        .bg(pill_bg)
                        .text_color(pill_fg)
                        .border_2()
                        .border_color(if is_sel {
                            highlight_color
                        } else {
                            transparent_black()
                        })
                        .when(is_sel, |el| el.font_weight(FontWeight::BOLD))
                        .when(!is_sel, |el| el.hover(|s| s.opacity(0.85)))
                        .text_xs()
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.accept_tag_prompt_suggestion(Some(ix), window, cx);
                            }),
                        )
                        .child(label),
                );
            }
            if total_candidates > shown_count {
                suggestions_row = suggestions_row.child(
                    div()
                        .py_1()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!("+{} more", total_candidates - shown_count)),
                );
            }
        }

        div()
            .id("tag-prompt-backdrop")
            .occlude()
            .key_context("TagPrompt")
            .on_action(cx.listener(|this, _: &DismissOverlay, window, cx| {
                if !this.cancel_tag_prompt_walk(window, cx) {
                    this.close_tag_prompt(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CompleteAccept, window, cx| {
                this.accept_tag_prompt_suggestion(None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CompleteNext, window, cx| {
                this.step_tag_prompt_suggestion(1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CompletePrev, window, cx| {
                this.step_tag_prompt_suggestion(-1, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_tag_prompt(window, cx);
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
                    .id("tag-prompt-card")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(rems(34.0))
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
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(prompt.target.title().to_string()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .truncate()
                                    .child(prompt.target.subtitle().to_string()),
                            ),
                    )
                    .when(!prompt.target.current_tags().is_empty(), |el| {
                        el.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("Current tags (click to toggle removal):"),
                                )
                                .child(current_row),
                        )
                    })
                    .child(Input::new(&prompt.input).small().cleanable(true))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(if is_remove {
                                        "Remove tag:"
                                    } else {
                                        "Add tag:"
                                    })
                                    .child("↑/↓ choose · Tab accept · Esc back"),
                            )
                            .child(suggestions_row),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("tag-prompt-cancel")
                                    .small()
                                    .outline()
                                    .label("Cancel (Esc)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_tag_prompt(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("tag-prompt-apply")
                                    .small()
                                    .primary()
                                    .label("Apply (Enter)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_tag_prompt(window, cx);
                                    })),
                            ),
                    ),
            )
    }

    fn render_search_editor_overlay(
        &self,
        editor: &SearchEditorState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let bg = theme.background;
        let secondary = theme.secondary;
        let border = theme.border;
        let fg = theme.foreground;
        let muted_fg = theme.muted_foreground;
        let hover_bg = theme.list_hover;
        let active_bg = theme.list_active;
        let accent = theme.list_active_border;

        let filter = editor.icon_filter_input.read(cx).value().to_string();
        let preview_name = editor.name_input.read(cx).value().to_string();
        let preview_query = editor.query_input.read(cx).value().to_string();
        let active_icon = effective_search_icon(
            editor.selected_icon.as_deref(),
            &preview_name,
            &preview_query,
        );
        let icon_choices = search_icons(&filter, 96);

        let mut icon_grid = div()
            .id("search-editor-icon-grid")
            .max_h(rems(12.5))
            .overflow_y_scroll()
            .p_2()
            .rounded_md()
            .bg(secondary)
            .border_1()
            .border_color(border)
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_1();

        if icon_choices.is_empty() {
            icon_grid = icon_grid.child(
                div()
                    .w_full()
                    .py_3()
                    .text_center()
                    .text_xs()
                    .text_color(muted_fg)
                    .child("No matching Lucide icons"),
            );
        } else {
            for (ix, icon_name) in icon_choices.into_iter().enumerate() {
                let is_selected = editor.selected_icon.as_deref() == Some(icon_name);
                let chosen = icon_name.to_string();
                let tip_label = icon_name.to_string();
                icon_grid = icon_grid.child(
                    div()
                        .id(("icon-pick", ix))
                        .w_8()
                        .h_8()
                        .rounded_md()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .bg(if is_selected {
                            active_bg
                        } else {
                            transparent_black()
                        })
                        .hover(move |s| s.bg(if is_selected { active_bg } else { hover_bg }))
                        .tooltip(move |window, cx| {
                            Tooltip::new(tip_label.clone()).build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(ed) = &mut this.search_editor {
                                ed.selected_icon = Some(chosen.clone());
                                cx.notify();
                            }
                        }))
                        .child(
                            lucide_icon(icon_name)
                                .size_4()
                                .text_color(if is_selected { fg } else { muted_fg }),
                        ),
                );
            }
        }

        let title = match &editor.old_name {
            Some(old) => format!("Edit Saved Search — {old}"),
            None => "New Saved Search".to_string(),
        };
        let delete_name = editor.old_name.clone();

        div()
            .id("search-editor-backdrop")
            .occlude()
            .key_context("SearchEditor")
            .on_action(cx.listener(|this, _: &DismissOverlay, window, cx| {
                this.close_search_editor(window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_search_editor(window, cx);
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
                    .id("search-editor-card")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(rems(34.0))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_5()
                    .rounded_lg()
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(lucide_icon(active_icon).size_4().text_color(accent))
                                    .child(
                                        div()
                                            .text_base()
                                            .font_weight(FontWeight::BOLD)
                                            .child(title),
                                    ),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted_fg)
                                    .child(match &editor.selected_icon {
                                        Some(ic) => format!("icon: {ic}"),
                                        None => format!("icon: auto ({active_icon})"),
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_xs().text_color(muted_fg).child("Name"))
                            .child(Input::new(&editor.name_input).small().cleanable(true)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(div().text_xs().text_color(muted_fg).child("Notmuch query"))
                            .child(Input::new(&editor.query_input).small().cleanable(true)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted_fg)
                                    .child("Group (optional)"),
                            )
                            .child(Input::new(&editor.group_input).small().cleanable(true)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1p5()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(muted_fg)
                                            .child("Icon (click to pick):"),
                                    )
                                    .when(editor.selected_icon.is_some(), |el| {
                                        el.child(
                                            Button::new("search-editor-icon-auto")
                                                .xsmall()
                                                .outline()
                                                .label("Reset to auto")
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    if let Some(ed) = &mut this.search_editor {
                                                        ed.selected_icon = None;
                                                        cx.notify();
                                                    }
                                                })),
                                        )
                                    }),
                            )
                            .child(
                                Input::new(&editor.icon_filter_input)
                                    .small()
                                    .cleanable(true),
                            )
                            .child(icon_grid),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(div().when_some(delete_name, |el, del_name| {
                                el.child(
                                    Button::new("search-editor-delete")
                                        .small()
                                        .danger()
                                        .label("Delete")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.request_delete_saved_search(
                                                del_name.clone(),
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Button::new("search-editor-cancel")
                                            .small()
                                            .outline()
                                            .label("Cancel (Esc)")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.close_search_editor(window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("search-editor-save")
                                            .small()
                                            .primary()
                                            .label("Save (Enter)")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.submit_search_editor(window, cx);
                                            })),
                                    ),
                            ),
                    ),
            )
    }

    fn render_context_menu_overlay(
        &self,
        menu: &ContextMenuState,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let bg = theme.popover;
        let fg = theme.popover_foreground;
        let muted_fg = theme.muted_foreground;
        let border = theme.border;
        let active_bg = theme.primary;
        let active_fg = theme.primary_foreground;

        let rem_px: f32 = window.rem_size().into();
        let menu_w = px(15.0 * rem_px);
        let mut est_h = 0.6 * rem_px;
        if menu.header.is_some() {
            est_h += 2.0 * rem_px;
        }
        for entry in &menu.entries {
            est_h += match entry {
                ContextMenuEntry::Item { .. } => 2.0 * rem_px,
                ContextMenuEntry::Separator => 0.6 * rem_px,
            };
        }
        let menu_h = px(est_h);
        let viewport = window.viewport_size();
        let margin = px(8.0);
        let max_x = (viewport.width - menu_w - margin).max(margin);
        let max_y = (viewport.height - menu_h - margin).max(margin);
        let left = menu.position.x.min(max_x).max(margin);
        let top = menu.position.y.min(max_y).max(margin);

        let mut card = div()
            .id("sidebar-context-menu-card")
            .w(menu_w)
            .py_1()
            .rounded_lg()
            .bg(bg)
            .border_1()
            .border_color(border)
            .shadow_lg()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

        if let Some(header) = &menu.header {
            card = card
                .child(
                    div()
                        .px_3()
                        .py_1p5()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(muted_fg)
                        .truncate()
                        .child(header.clone()),
                )
                .child(div().w_full().h(px(1.0)).mb_1().bg(border));
        }

        for (ix, entry) in menu.entries.iter().enumerate() {
            match entry {
                ContextMenuEntry::Separator => {
                    card = card.child(div().w_full().h(px(1.0)).my_1().bg(border));
                }
                ContextMenuEntry::Item {
                    icon,
                    label,
                    shortcut,
                    enabled,
                    ..
                } => {
                    let enabled = *enabled;
                    let is_selected = enabled && menu.selected == ix;
                    let row_bg = if is_selected {
                        active_bg
                    } else {
                        transparent_black()
                    };
                    let icon_fg = if is_selected { active_fg } else { muted_fg };
                    let label_fg = if is_selected {
                        active_fg
                    } else if enabled {
                        fg
                    } else {
                        muted_fg
                    };
                    let key_fg = if is_selected { active_fg } else { muted_fg };

                    let mut row = div()
                        .id(("ctx-menu-item", ix))
                        .px_3()
                        .py_1p5()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2p5()
                        .bg(row_bg)
                        .when(!enabled, |el| el.opacity(0.45))
                        .when(enabled, |el| {
                            el.cursor_pointer()
                                .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                    if *hovered {
                                        if let Some(m) = &mut this.context_menu {
                                            if m.selected != ix {
                                                m.selected = ix;
                                                cx.notify();
                                            }
                                        }
                                    }
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.activate_context_menu_item(ix, window, cx);
                                    }),
                                )
                        })
                        .child(if icon.is_empty() {
                            // No icon (an unchecked choice): keep the labels aligned.
                            div().size_4().flex_shrink_0().into_any_element()
                        } else {
                            lucide_icon(icon).size_4().flex_shrink_0().text_color(icon_fg).into_any_element()
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_sm()
                                .text_color(label_fg)
                                .child(label.clone()),
                        );

                    if let Some(key) = shortcut {
                        row = row.child(
                            div()
                                .flex_shrink_0()
                                .text_xs()
                                .text_color(key_fg)
                                .child(key.clone()),
                        );
                    }

                    card = card.child(row);
                }
            }
        }

        div()
            .id("sidebar-context-menu-backdrop")
            .occlude()
            .track_focus(&menu.focus)
            .key_context("ContextMenu")
            .on_action(cx.listener(|this, _: &DismissOverlay, window, cx| {
                this.close_context_menu(window, cx);
            }))
            .on_action(cx.listener(|this, _: &MenuDown, _, cx| {
                this.step_context_menu(1, cx);
            }))
            .on_action(cx.listener(|this, _: &MenuUp, _, cx| {
                this.step_context_menu(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &MenuSelect, window, cx| {
                if let Some(ix) = this.context_menu.as_ref().map(|m| m.selected) {
                    this.activate_context_menu_item(ix, window, cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_context_menu(window, cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| {
                    this.close_context_menu(window, cx);
                }),
            )
            .absolute()
            .inset_0()
            // Placed by its measured size, so a long menu opened near the
            // bottom (the status bar's theme menu) still fits the window.
            .child(
                anchored()
                    .position(point(left, top))
                    .snap_to_window_with_margin(margin)
                    .child(card),
            )
    }

    fn render_delete_confirm_overlay(
        &self,
        name: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let matched_query = AppConfig::global(cx)
            .effective_searches()
            .into_iter()
            .find(|s| s.name == name)
            .map(|s| s.query);

        div()
            .id("delete-confirm-backdrop")
            .occlude()
            .track_focus(&self.delete_confirm_focus)
            .key_context("ConfirmDelete")
            .on_action(cx.listener(|this, _: &ConfirmOverlay, window, cx| {
                this.confirm_delete_saved_search(window, cx);
            }))
            .on_action(cx.listener(|this, _: &DismissOverlay, window, cx| {
                this.close_delete_confirm(window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_delete_confirm(window, cx);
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
                    .id("delete-confirm-card")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(rems(26.0))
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
                            .child(lucide_icon("trash").size_4().text_color(theme.danger))
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::BOLD)
                                    .child("Delete saved search?"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.foreground)
                                    .child(format!("Remove \"{name}\" from your saved searches?")),
                            )
                            .when_some(matched_query, |el, query| {
                                el.child(
                                    div()
                                        .px_2()
                                        .py_1()
                                        .rounded_sm()
                                        .bg(theme.secondary)
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .truncate()
                                        .child(query),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("delete-confirm-cancel")
                                    .small()
                                    .outline()
                                    .label("Cancel (Esc / n)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_delete_confirm(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("delete-confirm-ok")
                                    .small()
                                    .danger()
                                    .label("Delete (Enter / y)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.confirm_delete_saved_search(window, cx);
                                    })),
                            ),
                    ),
            )
    }
    fn render_bulk_confirm_overlay(
        &self,
        confirm: &BulkConfirmState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let diff_summary = format_tag_label(&confirm.add, &confirm.remove);
        let icon_name = if confirm.add.iter().any(|t| t == "deleted") {
            "trash"
        } else if confirm.add.iter().any(|t| t == "spam") {
            "octagon-alert"
        } else {
            "tag"
        };
        let icon_color = if confirm.is_danger {
            theme.danger
        } else {
            theme.primary
        };
        let confirm_btn = {
            let btn = Button::new("bulk-confirm-ok")
                .small()
                .label("Apply (Enter / y)");
            let btn = if confirm.is_danger {
                btn.danger()
            } else {
                btn.primary()
            };
            btn.on_click(cx.listener(|this, _, window, cx| {
                this.confirm_bulk_mutation(window, cx);
            }))
        };

        div()
            .id("bulk-confirm-backdrop")
            .occlude()
            .track_focus(&self.bulk_confirm_focus)
            .key_context("ConfirmBulk")
            .on_action(cx.listener(|this, _: &ConfirmOverlay, window, cx| {
                this.confirm_bulk_mutation(window, cx);
            }))
            .on_action(cx.listener(|this, _: &DismissOverlay, window, cx| {
                this.close_bulk_confirm(window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_bulk_confirm(window, cx);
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
                    .id("bulk-confirm-card")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(rems(26.0))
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
                                    .child("Confirm bulk action"),
                            ),
                    )
                    .child(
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
                                    .child(confirm.prompt.clone()),
                            )
                            .when(!diff_summary.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_color(theme.muted_foreground)
                                        .child(format!("Tag changes: {diff_summary} (u to undo)")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("bulk-confirm-cancel")
                                    .small()
                                    .outline()
                                    .label("Cancel (Esc / n)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_bulk_confirm(window, cx);
                                    })),
                            )
                            .child(confirm_btn),
                    ),
            )
    }

    fn render_lightbox(
        &self,
        lb: &LightboxState,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let att = &lb.items[lb.cursor];
        let many = lb.items.len() > 1;
        let fg = hsla(0.0, 0.0, 0.92, 1.0);
        let dim = hsla(0.0, 0.0, 0.70, 1.0);
        let button_bg = hsla(0.0, 0.0, 1.0, 0.10);
        let button_hover = hsla(0.0, 0.0, 1.0, 0.20);

        // The image at its own size (1:1 on screen pixels), shrunk to fit
        // between the bar and the arrows, or zoomed and moved.
        let geometry = LightboxGeometry::of(lb, window);
        let scale = geometry.map(|g| g.scale(lb.zoom));
        let body: AnyElement = match &lb.image {
            None => div().text_sm().text_color(dim).child("Loading…").into_any_element(),
            Some(Err(err)) => div()
                .text_sm()
                .text_color(theme.danger)
                .child(format!("Cannot show {}: {err}", att.name))
                .into_any_element(),
            Some(Ok(image)) => {
                let g = geometry.expect("an image has a geometry");
                let s = g.scale(lb.zoom);
                let (shown_w, shown_h) = (g.w * s, g.h * s);
                // The pan as it fits now (the window may have changed size).
                let pan = g.clamp_pan(s, lb.pan);
                let movable = shown_w > g.area_w + 0.5 || shown_h > g.area_h + 0.5;
                let dragging = lb.drag.is_some();
                img(image.clone())
                    .id("lightbox-image")
                    .flex_shrink_0()
                    .w(px(shown_w))
                    .h(px(shown_h))
                    .relative()
                    .left(px(pan.0))
                    .top(px(pan.1))
                    .when(lb.zoom.is_none(), |el| el.rounded_md())
                    .when(movable, |el| {
                        if dragging { el.cursor_grabbing() } else { el.cursor_grab() }
                    })
                    // A click on the image itself keeps it open: it drags
                    // the image, and a double click zooms.
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            if event.click_count >= 2 {
                                this.toggle_lightbox_zoom(Some(event.position), window, cx);
                            } else if let Some(lb) = &mut this.lightbox {
                                lb.drag = Some((event.position, pan));
                                cx.notify();
                            }
                        }),
                    )
                    .into_any_element()
            }
        };

        let button = |id: &'static str, icon: &'static str, tip: &'static str| {
            div()
                .id(id)
                .p_1p5()
                .rounded_md()
                .bg(button_bg)
                .hover(|s| s.bg(button_hover))
                .cursor_pointer()
                .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                .child(lucide_icon(icon).size_4().text_color(fg))
        };
        let arrow = |id: &'static str, icon: &'static str, tip: &'static str, delta: isize| {
            div()
                .id(id)
                .flex_shrink_0()
                .w(px(LIGHTBOX_ARROW_W))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .when(many, |d| {
                    d.child(
                        div()
                            .id((id, 1usize))
                            .p_2()
                            .rounded_full()
                            .bg(button_bg)
                            .hover(|s| s.bg(button_hover))
                            .cursor_pointer()
                            .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.step_lightbox(delta, window, cx);
                                }),
                            )
                            .child(lucide_icon(icon).size_5().text_color(fg)),
                    )
                })
        };

        div()
            .id("lightbox")
            .occlude()
            .track_focus(&lb.focus_handle)
            .key_context("Lightbox")
            .on_action(cx.listener(|this, _: &LightboxNext, window, cx| this.step_lightbox(1, window, cx)))
            .on_action(cx.listener(|this, _: &LightboxPrev, window, cx| this.step_lightbox(-1, window, cx)))
            .on_action(cx.listener(|this, _: &LightboxOpen, window, cx| {
                this.lightbox_op(AttachmentOp::Open, window, cx)
            }))
            .on_action(cx.listener(|this, _: &LightboxSave, window, cx| {
                this.lightbox_op(AttachmentOp::Save, window, cx)
            }))
            .on_action(cx.listener(|this, _: &LightboxClose, window, cx| this.close_lightbox(window, cx)))
            .on_action(cx.listener(|this, _: &LightboxZoomIn, window, cx| {
                this.zoom_lightbox(None, window, cx, |s, _| s * 1.25)
            }))
            .on_action(cx.listener(|this, _: &LightboxZoomOut, window, cx| {
                this.zoom_lightbox(None, window, cx, |s, _| s / 1.25)
            }))
            .on_action(cx.listener(|this, _: &LightboxFit, window, cx| {
                this.zoom_lightbox(None, window, cx, |_, fit| fit)
            }))
            .on_action(cx.listener(|this, _: &LightboxActualSize, window, cx| {
                this.zoom_lightbox(None, window, cx, |_, _| 1.0)
            }))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                let Some((from, pan)) = this.lightbox.as_ref().and_then(|lb| lb.drag) else {
                    return;
                };
                if event.pressed_button != Some(MouseButton::Left) {
                    // Let go outside the window.
                    if let Some(lb) = &mut this.lightbox {
                        lb.drag = None;
                    }
                    cx.notify();
                    return;
                }
                let moved = event.position - from;
                this.pan_lightbox(
                    (pan.0 + f32::from(moved.x), pan.1 + f32::from(moved.y)),
                    window,
                    cx,
                );
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if let Some(lb) = &mut this.lightbox
                        && lb.drag.take().is_some()
                    {
                        cx.notify();
                    }
                }),
            )
            // A click beside the image closes it.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_lightbox(window, cx)),
            )
            .absolute()
            .inset_0()
            .bg(hsla(0.0, 0.0, 0.0, 0.88))
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(LIGHTBOX_BAR_H))
                    .flex_shrink_0()
                    .px_4()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .items_baseline()
                            .gap_2()
                            .child(div().min_w_0().truncate().text_sm().text_color(fg).child(att.name.clone()))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(dim)
                                    .child(if many {
                                        format!(
                                            "{} of {} · {}",
                                            lb.cursor + 1,
                                            lb.items.len(),
                                            attachments::format_size(att.size)
                                        )
                                    } else {
                                        attachments::format_size(att.size)
                                    }),
                            ),
                    )
                    .when_some(scale, |el, s| {
                        el.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .child(button("lightbox-zoom-out", "zoom-out", "Zoom out (-)").on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.zoom_lightbox(None, window, cx, |s, _| s / 1.25);
                                    }),
                                ))
                                .child(
                                    div()
                                        .id("lightbox-zoom-level")
                                        .w(px(52.0))
                                        .py_1()
                                        .rounded_md()
                                        .flex()
                                        .justify_center()
                                        .text_xs()
                                        .text_color(dim)
                                        .hover(|st| st.bg(button_bg).text_color(fg))
                                        .cursor_pointer()
                                        .tooltip(|window, cx| {
                                            Tooltip::new("Fit (0) · actual size (1)").build(window, cx)
                                        })
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.toggle_lightbox_zoom(None, window, cx);
                                            }),
                                        )
                                        .child(format!("{:.0}%", s * 100.0)),
                                )
                                .child(button("lightbox-zoom-in", "zoom-in", "Zoom in (+)").on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.zoom_lightbox(None, window, cx, |s, _| s * 1.25);
                                    }),
                                )),
                        )
                    })
                    .child(
                        button("lightbox-open", "external-link", "Open in another app (Enter)").on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.lightbox_op(AttachmentOp::Open, window, cx);
                            }),
                        ),
                    )
                    .child(button("lightbox-save", "download", "Save (s)").on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.lightbox_op(AttachmentOp::Save, window, cx);
                        }),
                    ))
                    .child(button("lightbox-close", "x", "Close (Esc)").on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.close_lightbox(window, cx);
                        }),
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .pb_8()
                    .flex()
                    .flex_row()
                    .items_center()
                    .child(arrow("lightbox-prev", "chevron-left", "Previous (←)", -1))
                    .child(
                        div()
                            .id("lightbox-stage")
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .relative()
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .justify_center()
                            // The wheel zooms about the mouse; a touchpad's
                            // swipe moves a zoomed image (Ctrl+swipe zooms).
                            .on_scroll(cx.listener(|this, event: &ScrollEvent, window, cx| {
                                cx.stop_propagation();
                                let zoom_by = match event.delta {
                                    ScrollDelta::Lines(lines) => 1.2f32.powf(lines.y),
                                    ScrollDelta::Pixels(d) if event.modifiers.control => {
                                        (f32::from(d.y) * 0.005).exp()
                                    }
                                    ScrollDelta::Pixels(d) => {
                                        if let Some(pan) = this.lightbox.as_ref().map(|lb| lb.pan) {
                                            this.pan_lightbox(
                                                (pan.0 + f32::from(d.x), pan.1 + f32::from(d.y)),
                                                window,
                                                cx,
                                            );
                                        }
                                        return;
                                    }
                                };
                                if zoom_by != 1.0 {
                                    this.zoom_lightbox(Some(event.position), window, cx, |s, _| s * zoom_by);
                                }
                            }))
                            .child({
                                let stage = lb.stage.clone();
                                canvas(move |bounds, _, _| stage.set(bounds), |_, _, _, _| {})
                                    .absolute()
                                    .size_full()
                            })
                            .child(body),
                    )
                    .child(arrow("lightbox-next", "chevron-right", "Next (→)", 1)),
            )
    }

    fn render_attachment_modal_overlay(
        &self,
        modal: &AttachmentModalState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let border = theme.border;
        let bg = theme.background;
        let sec_bg = theme.secondary;
        let muted_bg = theme.muted;
        let fg = theme.foreground;
        let muted_fg = theme.muted_foreground;
        let hover_bg = theme.list_hover;
        let active_bg = theme.list_active;
        let danger = theme.danger;

        let total = modal.items.len();
        let total_bytes: usize = modal.items.iter().map(|a| a.size).sum();
        let summary = if total > 0 {
            Some(format!(
                "{total} file{} · {}",
                if total == 1 { "" } else { "s" },
                format_size(total_bytes)
            ))
        } else {
            None
        };

        let mut list_box = div()
            .id("attach-modal-rows")
            .max_h(rems(22.0))
            .overflow_y_scroll()
            .flex()
            .flex_col();

        if let Some(err) = &modal.error {
            list_box = list_box.child(
                div()
                    .p_4()
                    .text_sm()
                    .text_color(danger)
                    .child(format!("Error reading attachments: {err}")),
            );
        } else if total == 0 {
            list_box = list_box.child(
                div()
                    .p_4()
                    .text_sm()
                    .text_color(muted_fg)
                    .child("No attachments on this message."),
            );
        } else {
            for (ix, att) in modal.items.iter().enumerate() {
                let selected = ix == modal.cursor;
                let icon_name = attachment_icon(&att.name, &att.mime);
                let kind = attachment_kind(&att.name, &att.mime);
                let size_label = format_size(att.size);
                let num_label = if ix < 9 {
                    format!("{}", ix + 1)
                } else {
                    String::new()
                };
                let mime_tip = att.mime.clone();
                let name_menu = att.name.clone();
                let path_menu = modal.message_path.clone();
                let att_index = att.index;
                let previewable = attachments::wants_thumbnail(att);

                let row_action_btn = |id: (&'static str, usize),
                                      icon: &'static str,
                                      tip: &'static str,
                                      op: AttachmentOp| {
                    div()
                        .id(id)
                        .w_7()
                        .h_7()
                        .rounded_md()
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(move |s| s.bg(muted_bg).text_color(fg))
                        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.select_attachment_modal(ix, cx);
                                this.trigger_attachment_modal_op(ix, op, window, cx);
                            }),
                        )
                        .child(lucide_icon(icon).size_3p5().text_color(muted_fg))
                };

                list_box = list_box.child(
                    div()
                        .id(("attach-modal-row", ix))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2p5()
                        .px_3()
                        .py_2()
                        .bg(if selected {
                            active_bg
                        } else {
                            transparent_black()
                        })
                        .when(ix == 0, |el| el.rounded_t(px(5.0)))
                        .when(ix + 1 == total, |el| el.rounded_b(px(5.0)))
                        .when(ix + 1 < total, |el| {
                            el.border_b_1().border_color(border.opacity(0.55))
                        })
                        .hover(move |s| s.bg(if selected { active_bg } else { hover_bg }))
                        .cursor_pointer()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                this.select_attachment_modal(ix, cx);
                                let op = if event.modifiers.shift {
                                    AttachmentOp::Save
                                } else {
                                    AttachmentOp::Open
                                };
                                this.trigger_attachment_modal_op(ix, op, window, cx);
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.select_attachment_modal(ix, cx);
                                this.open_attachment_context_menu(
                                    path_menu.clone(),
                                    att_index,
                                    name_menu.clone(),
                                    previewable,
                                    total,
                                    event.position,
                                    window,
                                    cx,
                                );
                            }),
                        )
                        .when(!num_label.is_empty(), |el| {
                            el.child(
                                div()
                                    .w_5()
                                    .h_5()
                                    .rounded_sm()
                                    .bg(muted_bg)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(muted_fg)
                                    .child(num_label),
                            )
                        })
                        .child(
                            div()
                                .w_7()
                                .h_7()
                                .rounded_md()
                                .bg(muted_bg)
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .child(
                                    lucide_icon(icon_name)
                                        .size_4()
                                        .text_color(if selected { fg } else { muted_fg }),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .child(
                                    render_attachment_name(&att.name)
                                        .text_sm()
                                        .font_weight(if selected {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(fg),
                                )
                                .child(
                                    div()
                                        .id(("attach-modal-meta", ix))
                                        .text_xs()
                                        .text_color(muted_fg)
                                        .truncate()
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(mime_tip.clone()).build(window, cx)
                                        })
                                        .child(format!("{kind} · {size_label}")),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_0p5()
                                .flex_shrink_0()
                                .when(previewable, |el| {
                                    el.child(row_action_btn(
                                        ("attach-modal-preview", ix),
                                        "eye",
                                        "Preview (v)",
                                        AttachmentOp::Preview,
                                    ))
                                })
                                .child(row_action_btn(
                                    ("attach-modal-open", ix),
                                    "external-link",
                                    "Open (Enter)",
                                    AttachmentOp::Open,
                                ))
                                .child(row_action_btn(
                                    ("attach-modal-save", ix),
                                    "download",
                                    "Save (s)",
                                    AttachmentOp::Save,
                                ))
                                .child(row_action_btn(
                                    ("attach-modal-save-as", ix),
                                    "save",
                                    "Save as… (a)",
                                    AttachmentOp::SaveAs,
                                )),
                        ),
                );
            }
        }

        div()
            .id("attachment-modal-backdrop")
            .occlude()
            .track_focus(&modal.focus_handle)
            .key_context("AttachmentBar")
            .on_action(cx.listener(|this, _: &AttachDown, _, cx| {
                this.step_attachment_modal(1, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachUp, _, cx| {
                this.step_attachment_modal(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachOpen, window, cx| {
                if let Some(ix) = this.attachment_modal.as_ref().map(|m| m.cursor) {
                    this.trigger_attachment_modal_op(ix, AttachmentOp::Open, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &AttachSave, window, cx| {
                if let Some(ix) = this.attachment_modal.as_ref().map(|m| m.cursor) {
                    this.trigger_attachment_modal_op(ix, AttachmentOp::Save, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &AttachSaveAs, window, cx| {
                if let Some(ix) = this.attachment_modal.as_ref().map(|m| m.cursor) {
                    this.trigger_attachment_modal_op(ix, AttachmentOp::SaveAs, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &AttachSaveAll, window, cx| {
                this.trigger_attachment_modal_save_all(window, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachClose, window, cx| {
                this.close_attachment_modal(window, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachSelect1, _, cx| {
                this.select_attachment_modal(0, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachSelect2, _, cx| {
                this.select_attachment_modal(1, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachSelect3, _, cx| {
                this.select_attachment_modal(2, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachSelect4, _, cx| {
                this.select_attachment_modal(3, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachSelect5, _, cx| {
                this.select_attachment_modal(4, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachSelect6, _, cx| {
                this.select_attachment_modal(5, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachSelect7, _, cx| {
                this.select_attachment_modal(6, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachSelect8, _, cx| {
                this.select_attachment_modal(7, cx);
            }))
            .on_action(cx.listener(|this, _: &AttachPreview, window, cx| {
                if let Some(ix) = this.attachment_modal.as_ref().map(|m| m.cursor) {
                    this.trigger_attachment_modal_op(ix, AttachmentOp::Preview, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &AttachSelect9, _, cx| {
                this.select_attachment_modal(8, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_attachment_modal(window, cx);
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
                    .id("attachment-modal-card")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(rems(36.0))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_5()
                    .rounded_lg()
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .shadow_lg()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_start()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                lucide_icon("paperclip")
                                                    .size_4()
                                                    .flex_shrink_0()
                                                    .text_color(muted_fg),
                                            )
                                            .child(
                                                div()
                                                    .text_base()
                                                    .font_weight(FontWeight::BOLD)
                                                    .child("Attachments"),
                                            )
                                            .when_some(summary, |el, s| {
                                                el.child(
                                                    div()
                                                        .px_1p5()
                                                        .py_0p5()
                                                        .rounded_sm()
                                                        .bg(muted_bg)
                                                        .text_xs()
                                                        .text_color(muted_fg)
                                                        .child(s),
                                                )
                                            }),
                                    )
                                    .when(!modal.from.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .text_xs()
                                                .text_color(muted_fg)
                                                .truncate()
                                                .child(modal.from.clone()),
                                        )
                                    }),
                            )
                            .child(
                                Button::new("attach-modal-close")
                                    .xsmall()
                                    .outline()
                                    .label("Esc")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_attachment_modal(window, cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .rounded_md()
                            .border_1()
                            .border_color(border)
                            .bg(sec_bg)
                            .overflow_hidden()
                            .child(list_box),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .text_xs()
                                    .text_color(muted_fg)
                                    .truncate()
                                    .child(
                                        "j/k · 1-9 · Enter open · s save · a save as · S save all",
                                    ),
                            )
                            .when(total > 1, |el| {
                                el.child(
                                    Button::new("attach-modal-save-all")
                                        .small()
                                        .primary()
                                        .label(format!("Save all ({total})"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.trigger_attachment_modal_save_all(window, cx);
                                        })),
                                )
                            }),
                    ),
            )
    }

    fn render_attachment_confirm_overlay(
        &self,
        confirm: &AttachmentConfirmState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .id("attach-confirm-backdrop")
            .occlude()
            .track_focus(&self.attachment_confirm_focus)
            .key_context("ConfirmAttachment")
            .on_action(cx.listener(|this, _: &ConfirmOverlay, window, cx| {
                this.confirm_risky_attachment(window, cx);
            }))
            .on_action(cx.listener(|this, _: &DismissOverlay, window, cx| {
                this.close_attachment_confirm(window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_attachment_confirm(window, cx);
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
                    .id("attach-confirm-card")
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
                            .child(
                                lucide_icon("triangle-alert")
                                    .size_4()
                                    .text_color(theme.danger),
                            )
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::BOLD)
                                    .child("Open potentially unsafe attachment?"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .p_3()
                            .rounded_md()
                            .bg(theme.secondary)
                            .text_xs()
                            .child(
                                render_attachment_name(&confirm.name)
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground),
                            )
                            .child(
                                div()
                                    .text_color(theme.muted_foreground)
                                    .child(format!(
                                        "{}. Only open files from senders you trust.",
                                        confirm.reason
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("attach-confirm-cancel")
                                    .small()
                                    .outline()
                                    .label("Cancel (Esc / n)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_attachment_confirm(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("attach-confirm-ok")
                                    .small()
                                    .danger()
                                    .label("Open anyway (Enter / y)")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.confirm_risky_attachment(window, cx);
                                    })),
                            ),
                    ),
            )
    }
}

/// The 2px line over a split pane: the accent while it has focus.
fn format_tag_label(add: &[String], remove: &[String]) -> String {
    let mut parts = Vec::with_capacity(add.len() + remove.len());
    for tag in add {
        parts.push(format!("+{tag}"));
    }
    for tag in remove {
        parts.push(format!("-{tag}"));
    }
    parts.join(" ")
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        perf::on_frame(window, cx);
        let bg = cx.theme().background;
        let fg = cx.theme().foreground;
        let danger = cx.theme().danger;
        let danger_fg = cx.theme().danger_foreground;
        // The frame meter and zoom badge are for the whole window: beside a
        // previewed thread they show once, in the preview's status bar at the
        // window's right edge, not also in the list's.
        if let Some(TabKind::Search { view, preview, .. }) = self.tabs.get(self.active_tab).map(|t| &t.kind) {
            let beside = AppConfig::global(cx).preview_pane && preview.shown.is_some();
            view.update(cx, |list, _| list.window_status = !beside);
        }
        let active_body: AnyElement = match self.tabs.get(self.active_tab).map(|t| &t.kind) {
            Some(TabKind::Search { view, preview, .. }) if AppConfig::global(cx).preview_pane => {
                self.render_split(view, preview, cx)
            }
            Some(TabKind::Search { view, .. }) => {
                div().flex_1().min_h_0().size_full().child(view.clone()).into_any_element()
            }
            Some(TabKind::Thread { view, .. }) => {
                div().flex_1().min_h_0().size_full().child(view.clone()).into_any_element()
            }
            Some(TabKind::Compose { view, .. }) => {
                div().flex_1().min_h_0().size_full().child(view.clone()).into_any_element()
            }
            None => div().flex_1().into_any_element(),
        };

        let sidebar_collapsed = self.sidebar.read(cx).is_collapsed();
        let sidebar_dragging = self.sidebar_drag.is_some();
        let sidebar_handle = if !sidebar_collapsed {
            let rem_px: f32 = window.rem_size().into();
            let sidebar_rem = AppConfig::global(cx).sidebar_width_px as f32 / 16.0;
            let accent = cx.theme().list_active_border;
            Some(
                div()
                    .id("sidebar-resize-handle")
                    .group("sidebar-resize-g")
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(sidebar_rem * rem_px - 4.0))
                    .w(px(8.0))
                    .cursor_col_resize()
                    .flex()
                    .justify_center()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.start_or_reset_sidebar_drag(event, cx);
                        }),
                    )
                    .child(
                        div()
                            .w(px(2.0))
                            .h_full()
                            .bg(if sidebar_dragging {
                                accent
                            } else {
                                transparent_black()
                            })
                            .group_hover("sidebar-resize-g", move |s| {
                                s.bg(if sidebar_dragging {
                                    accent
                                } else {
                                    accent.opacity(0.6)
                                })
                            }),
                    ),
            )
        } else {
            None
        };

        let mut container = div()
            .relative()
            .flex()
            .flex_row()
            .size_full()
            .bg(bg)
            .text_color(fg)
            .when(sidebar_dragging, |el| el.cursor_col_resize())
            .when(self.split_drag.is_some(), |el| el.cursor_col_resize())
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                this.update_sidebar_drag(event, window, cx);
                this.update_split_drag(event, window, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.finish_sidebar_drag(cx);
                    this.finish_split_drag(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.finish_sidebar_drag(cx);
                    this.finish_split_drag(cx);
                }),
            )
            .on_action(cx.listener(|this, _: &FocusSidebar, window, cx| {
                this.sidebar.update(cx, |s, cx| s.focus_sidebar(window, cx));
            }))
            .on_action(cx.listener(|this, _: &TogglePreview, window, cx| {
                this.toggle_preview(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, window, cx| {
                this.sidebar
                    .update(cx, |s, cx| s.toggle_collapsed(window, cx));
            }))
            .on_action(cx.listener(|this, _: &SaveCurrentSearch, window, cx| {
                this.open_save_current_search(window, cx);
            }))
            .on_action(cx.listener(|this, action: &SetTheme, window, cx| {
                this.set_theme(&action.name, window, cx);
            }))
            .on_action(cx.listener(|this, action: &OpenSavedSearch, window, cx| {
                this.open_saved_search(action.query.clone(), false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NewSearchTab, window, cx| {
                let q = this.default_new_tab_query(cx);
                this.open_search_tab(q, true, window, cx);
            }))
            .on_action(cx.listener(|this, _: &ComposeNew, window, cx| {
                this.open_compose_tab(ComposeStart::New, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                let ix = this.active_tab;
                this.close_tab_at(ix, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| {
                this.step_tab(1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PrevTab, window, cx| {
                this.step_tab(-1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectTab1, window, cx| this.select_tab(0, window, cx)))
            .on_action(cx.listener(|this, _: &SelectTab2, window, cx| this.select_tab(1, window, cx)))
            .on_action(cx.listener(|this, _: &SelectTab3, window, cx| this.select_tab(2, window, cx)))
            .on_action(cx.listener(|this, _: &SelectTab4, window, cx| this.select_tab(3, window, cx)))
            .on_action(cx.listener(|this, _: &SelectTab5, window, cx| this.select_tab(4, window, cx)))
            .on_action(cx.listener(|this, _: &SelectTab6, window, cx| this.select_tab(5, window, cx)))
            .on_action(cx.listener(|this, _: &SelectTab7, window, cx| this.select_tab(6, window, cx)))
            .on_action(cx.listener(|this, _: &SelectTab8, window, cx| this.select_tab(7, window, cx)))
            .on_action(cx.listener(|this, _: &SelectTab9, window, cx| this.select_tab(8, window, cx)))
            .on_action(cx.listener(|this, _: &TogglePerf, window, cx| this.toggle_perf(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleHelp, window, cx| {
                if this.help_open {
                    this.close_help(window, cx);
                } else {
                    this.open_help(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &UndoTag, window, cx| {
                this.request_undo_last_tag(window, cx);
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
            .child(self.sidebar.clone())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(self.render_tab_bar(cx))
                    .child(active_body),
            )
            .when_some(sidebar_handle, |el, h| el.child(h));

        if let Some((msg, is_error)) = &self.toast {
            let (toast_bg, toast_fg) = if *is_error {
                (danger, danger_fg)
            } else {
                (fg, bg)
            };
            container = container.child(
                div()
                    .absolute()
                    .bottom_8()
                    .right_4()
                    .px_3()
                    .py_1p5()
                    .rounded_md()
                    .bg(toast_bg)
                    .text_color(toast_fg)
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .child(msg.clone()),
            );
        }

        if let Some(modal) = &self.attachment_modal {
            container = container.child(self.render_attachment_modal_overlay(modal, cx));
        }

        if let Some(menu) = &self.context_menu {
            container = container.child(self.render_context_menu_overlay(menu, window, cx));
        } else if let Some(confirm) = &self.attachment_confirm {
            container = container.child(self.render_attachment_confirm_overlay(confirm, cx));
        } else if let Some(confirm) = &self.bulk_confirm {
            container = container.child(self.render_bulk_confirm_overlay(confirm, cx));
        } else if let Some(name) = &self.delete_confirm_target {
            container = container.child(self.render_delete_confirm_overlay(name, cx));
        } else if self.undo_confirm_open {
            if let Some(entry) = self.undo_stack.last() {
                container = container.child(self.render_undo_confirm_overlay(entry, cx));
            }
        } else if let Some(editor) = &self.search_editor {
            container = container.child(self.render_search_editor_overlay(editor, cx));
        } else if let Some(prompt) = &self.tag_prompt {
            container = container.child(self.render_tag_prompt_overlay(prompt, cx));
        } else if self.help_open {
            container = container.child(self.render_help_overlay(cx));
        }

        // Over everything else.
        if let Some(lb) = &self.lightbox {
            container = container.child(self.render_lightbox(lb, window, cx));
        }

        container
    }
}

/// Work around a `gpui-pre-wgpu` / `CosmicTextSystem` limitation on Linux where
/// variable-weight single-file fonts (such as NixOS's `NotoSans.ttf`) resolve
/// `FontWeight::NORMAL` and `FontWeight::BOLD` to the exact same `FontId`,
/// rendering every weight as Regular 400. When that happens, switch the theme's
/// UI font to the first installed static sans-serif family with distinct normal
/// and bold faces.
fn ensure_ui_font_supports_bold(cx: &mut App) {
    let has_distinct_bold = |ts: &TextSystem, family: &str| -> bool {
        let normal = ts.resolve_font(&Font {
            family: family.to_string().into(),
            weight: FontWeight::NORMAL,
            ..Default::default()
        });
        let bold = ts.resolve_font(&Font {
            family: family.to_string().into(),
            weight: FontWeight::BOLD,
            ..Default::default()
        });
        normal != bold
    };

    let current = cx.theme().font_family.clone();
    if has_distinct_bold(cx.text_system(), current.as_ref()) {
        return;
    }

    let installed: std::collections::HashSet<String> =
        cx.text_system().all_font_names().into_iter().collect();
    const CANDIDATES: &[&str] = &[
        "DejaVu Sans",
        "Liberation Sans",
        "Inter",
        "Ubuntu",
        "Cantarell",
        "Roboto",
        "FreeSans",
    ];
    for candidate in CANDIDATES {
        if installed.contains(*candidate) && has_distinct_bold(cx.text_system(), candidate) {
            Theme::update(cx, |theme| {
                theme.font_family = (*candidate).into();
            });
            return;
        }
    }
}

/// Soften `gpui-component`'s default dark theme (which uses near-black `#09090b`
/// backgrounds and near-white `#fafafa` text/primary buttons) into a calmer,
/// lower-contrast charcoal slate palette for comfortable long reading sessions.
fn apply_soft_dark_palette(theme: &mut Theme) {
    let hex = |rgb: u32| -> Hsla { rgba((rgb << 8) | 0xff).into() };
    let c = &mut theme.colors;

    // Surfaces (neutral charcoal greys, no pure black, no blue tint)
    c.background = hex(0x202020);
    c.list = hex(0x202020);
    c.list_even = hex(0x242424);
    c.list_head = hex(0x262626);
    c.list_hover = hex(0x2d2d2d);
    c.list_active = hex(0x3d3f44);
    c.list_active_border = hex(0xa9adb3);
    c.secondary = hex(0x282828);
    c.secondary_hover = hex(0x313131);
    c.secondary_active = hex(0x252525);
    c.muted = hex(0x2f2f2f);
    c.accent = hex(0x323232);
    c.popover = hex(0x282828);
    c.sidebar = hex(0x1d1d1d);
    c.sidebar_accent = hex(0x2d2d2d);

    // Borders & inputs
    c.border = hex(0x363636);
    c.input = hex(0x3c3c3c);
    c.ring = hex(0xa9adb3);

    // Text (soft off-white & mid grey, no harsh pure white)
    c.foreground = hex(0xd4d4d4);
    c.secondary_foreground = hex(0xcbcbcb);
    c.accent_foreground = hex(0xd4d4d4);
    c.popover_foreground = hex(0xd4d4d4);
    c.sidebar_foreground = hex(0xcbcbcb);
    c.sidebar_accent_foreground = hex(0xd4d4d4);
    c.muted_foreground = hex(0x939393);
    c.caret = hex(0xd4d4d4);

    // Buttons & primary accent (quiet grey; links keep the only blue)
    c.primary = hex(0x5a5d63);
    c.primary_hover = hex(0x66696f);
    c.primary_active = hex(0x4e5156);
    c.primary_foreground = hex(0xf0f0f0);
    c.button = hex(0x2e2e2e);
    c.button_hover = hex(0x383838);
    c.button_active = hex(0x282828);
    c.button_foreground = hex(0xd4d4d4);
    c.button_primary = hex(0x5a5d63);
    c.button_primary_hover = hex(0x66696f);
    c.button_primary_active = hex(0x4e5156);
    c.button_primary_foreground = hex(0xf0f0f0);
    c.button_secondary = hex(0x2e2e2e);
    c.button_secondary_hover = hex(0x383838);
    c.button_secondary_active = hex(0x282828);
    c.button_secondary_foreground = hex(0xd4d4d4);

    // Links, selection & scrollbars
    c.link = hex(0x7aa2e8);
    c.link_hover = hex(0x93b6f0);
    c.link_active = hex(0x648fd9);
    c.selection = rgba(0x8a8d9455).into();
    c.scrollbar_thumb = hex(0x454545);
    c.scrollbar_thumb_hover = hex(0x5d5d5d);
}

/// Apply theme mode (`[display] theme`), optional UI font override (or static
/// bold-capable fallback), and initial zoom factor when opening a window.
///
/// Order matters: `Theme::change` reloads theme defaults (including resetting
/// `font_family` and `font_size`), so font selection and zoom are applied after it.
fn apply_window_appearance_and_zoom(initial_zoom: f32, window: &mut Window, cx: &mut App) {
    let theme_pref = AppConfig::global(cx).theme.clone();
    let mode = match theme_pref {
        ThemePref::Auto => ThemeMode::from(window.appearance()),
        ThemePref::Light => ThemeMode::Light,
        ThemePref::Dark => ThemeMode::Dark,
        ThemePref::Named(ref p) if p.dark => ThemeMode::Dark,
        ThemePref::Named(_) => ThemeMode::Light,
    };
    Theme::change(mode, Some(window), cx);
    if let ThemePref::Named(palette) = theme_pref {
        Theme::update(cx, |theme| themes::apply(theme, &palette));
    } else if mode.is_dark() {
        Theme::update(cx, apply_soft_dark_palette);
    }

    let configured_font = AppConfig::global(cx).font_family.clone();
    if let Some(family) = configured_font {
        Theme::update(cx, |theme| {
            theme.font_family = family.into();
        });
    } else {
        ensure_ui_font_supports_bold(cx);
    }

    AppZoom::apply_initial(initial_zoom, window, cx);
}

/// Make glibc give every allocation of 1 MiB or more its own mapping, handed
/// back to the system on free. By default glibc raises this threshold to the
/// size of each large block freed, so HTML tile bitmaps (6-12 MiB, drawn on
/// many background threads) end up in per-thread arenas that keep their
/// memory after the tiles are gone: hundreds of MiB after some reading.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn fix_large_allocations() {
    unsafe extern "C" {
        fn mallopt(param: i32, value: i32) -> i32;
    }
    const M_MMAP_THRESHOLD: i32 = -3;
    // Setting it also turns off glibc's dynamic adjustment.
    unsafe { mallopt(M_MMAP_THRESHOLD, 1 << 20) };
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn fix_large_allocations() {}

/// Whether there is a display server to open the window on: Wayland
/// (`WAYLAND_DISPLAY`), or X11 (`DISPLAY`) in a build with the `x11` feature,
/// as GPUI picks them.
fn display_check(wayland: bool, x11_display: bool, x11_built: bool) -> Result<(), &'static str> {
    match (wayland, x11_display, x11_built) {
        (true, _, _) | (false, true, true) => Ok(()),
        (false, true, false) => Err(
            "only an X11 display ($DISPLAY) is set, and this build has no X11 support: \
             run it under Wayland, or build it with `--features x11`",
        ),
        (false, false, _) => Err("no display: WAYLAND_DISPLAY (or DISPLAY) isn't set"),
    }
}

fn main() {
    fix_large_allocations();
    attachments::clean_temp();
    let cli = Cli::parse();
    // GPUI quietly runs headless (no window at all) when the environment names
    // no display server this build can use: say so and stop instead.
    let env_set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    if let Err(msg) = display_check(env_set("WAYLAND_DISPLAY"), env_set("DISPLAY"), cfg!(feature = "x11")) {
        eprintln!("bolide: {msg}");
        std::process::exit(1);
    }
    let mut cfg = load_config(cli.config.as_deref());
    filters::set_active(cfg.part_filters.clone());

    let mode = cli.mode.unwrap_or(match cfg.body {
        BodyPref::Html => ViewMode::Blitz,
        BodyPref::Text => ViewMode::Textview,
    });
    let allow_remote_images = cli.allow_remote_images || cfg.allow_remote_images;
    let initial_zoom = cli.zoom.or(cfg.zoom).unwrap_or(1.0);
    let initial_query = cli
        .query
        .unwrap_or_else(|| cfg.default_startup_query());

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

    let window_title = match &single_email {
        Some(email) => format!("Bolide — {}", email.subject),
        None => format!("Bolide — {initial_query}"),
    };

    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);

            cx.on_action(|_: &Quit, cx| cx.quit());
            let key_errors = keymap::bind_keys_with_config(cx, &cfg);
            cfg.errors.extend(key_errors);
            cx.set_global(cfg);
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
                app_id: Some(config::APP_DIR.to_string()),
                ..Default::default()
            };

            if let Some(email) = single_email {
                gpui_kit::open_window(options, cx, move |window, cx| {
                    apply_window_appearance_and_zoom(initial_zoom, window, cx);
                    cx.new(|cx| {
                        MailViewer::new(email, mode, allow_remote_images, false, window, cx)
                    })
                })
                .detach_and_log_err(cx);
            } else {
                gpui_kit::open_window(options, cx, move |window, cx| {
                    apply_window_appearance_and_zoom(initial_zoom, window, cx);
                    cx.new(|cx| AppView::new(initial_query, mode, allow_remote_images, window, cx))
                })
                .detach_and_log_err(cx);
            }
        });
}

#[cfg(test)]
mod lightbox_tests {
    use super::{clamp_pan, pan_about};

    #[::core::prelude::v1::test]
    fn a_smaller_image_stays_in_the_middle() {
        assert_eq!(clamp_pan((40.0, -30.0), (300.0, 200.0), (800.0, 600.0)), (0.0, 0.0));
    }

    #[::core::prelude::v1::test]
    fn a_larger_image_moves_only_until_its_edge() {
        // 400 px wider than the area: 200 px each way; 100 px taller: 50.
        assert_eq!(clamp_pan((500.0, -10.0), (1200.0, 700.0), (800.0, 600.0)), (200.0, -10.0));
        assert_eq!(clamp_pan((-500.0, -90.0), (1200.0, 700.0), (800.0, 600.0)), (-200.0, -50.0));
    }

    #[::core::prelude::v1::test]
    fn zooming_keeps_the_point_under_the_mouse() {
        let (pan, anchor, old, new) = ((10.0, -20.0), (100.0, 50.0), 0.5, 2.0);
        let image_point = |pan: (f32, f32), s: f32| ((anchor.0 - pan.0) / s, (anchor.1 - pan.1) / s);
        let after = pan_about(pan, anchor, old, new);
        assert_eq!(image_point(pan, old), image_point(after, new));
        // About the middle, a centred image stays centred.
        assert_eq!(pan_about((0.0, 0.0), (0.0, 0.0), 1.0, 3.0), (0.0, 0.0));
    }
}

#[cfg(test)]
mod display_tests {
    use super::display_check;

    #[::core::prelude::v1::test]
    fn a_window_needs_a_display_the_build_can_use() {
        assert!(display_check(true, false, false).is_ok(), "Wayland");
        assert!(display_check(true, true, false).is_ok(), "Wayland wins over X11");
        assert!(display_check(false, true, true).is_ok(), "X11 in an x11 build");
        assert!(display_check(false, true, false).unwrap_err().contains("--features x11"));
        assert!(display_check(false, false, true).is_err(), "nothing set");
    }
}
