use std::time::Duration;

use gpui_kit::{
    AnyElement, AppContext, BorrowAppContext, Context, Entity, FocusHandle, FontWeight,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement,
    Pixels, Render, ScrollHandle, Styled, Subscription, Task, Window, component::ActiveTheme, div,
    prelude::FluentBuilder, px, transparent_black,
};

use crate::keymap;
use crate::{
    config::{self, AppConfig},
    lightbox::{self},
    links,
    mail::compose::ComposeStart,
    mail::notmuch_db::{self, DbRevision},
    mail_viewer::ViewMode,
    perf,
    sidebar::{SidebarEvent, SidebarView},
    zoom::{self, AppZoom},
};
use gpui_kit::component::input::InputState;

mod appearance;
mod attachment_modal;
mod config_reload;
mod context_menu;
mod help;
mod layout;
mod lightbox_view;
mod preview;
mod search_editor;
mod tabs;
mod tag_prompt;
mod tags;
pub use appearance::apply_window_appearance_and_zoom;
use attachment_modal::{AttachmentConfirmState, AttachmentModalState};
use config_reload::{ConfigStamp, config_file_stamp};
use context_menu::ContextMenuState;
use preview::PreviewPane;
use search_editor::SearchEditorState;
use tabs::{TabKind, WorkspaceTab};
use tag_prompt::TagPromptState;
use tags::{BulkConfirmState, TagTarget, UndoEntry};

/// Top-level Astroid-style multi-tab workspace: keeps any number of notmuch
/// search tabs and open thread tabs side-by-side with a saved-searches sidebar,
/// shared undo, tagging, and zoom synchronization.
pub struct AppView {
    sidebar: Entity<SidebarView>,
    _sidebar_sub: Subscription,
    tabs: Vec<WorkspaceTab>,
    active_tab: usize,
    /// The tab name the window title last showed, without the app name.
    window_title: String,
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
    lightbox: Option<lightbox::LightboxState>,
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

impl AppView {
    pub fn new(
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
                cx.background_executor().timer(Duration::from_secs(2)).await;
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
            window_title: String::new(),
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
        let (app, window_handle) = (cx.weak_entity(), window.window_handle());
        links::handle_mailto(cx, move |href, cx| {
            let start = ComposeStart::Mailto {
                href: href.to_string(),
            };
            window_handle
                .update(cx, |_, window, cx| {
                    app.update(cx, |this, cx| this.open_compose_tab(start, window, cx))
                })
                .is_ok_and(|opened| opened.is_ok())
        });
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

    fn notify_lists_and_compose(&self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            match &tab.kind {
                TabKind::Search { view, .. } => view.update(cx, |_, cx| cx.notify()),
                TabKind::Compose { view, .. } => view.update(cx, |_, cx| cx.notify()),
                TabKind::Thread { .. } | TabKind::Attached { .. } => {}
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
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        perf::on_frame(window, cx);
        self.sync_window_title(window, cx);
        let bg = cx.theme().background;
        let fg = cx.theme().foreground;
        let danger = cx.theme().danger;
        let danger_fg = cx.theme().danger_foreground;
        // The frame meter and zoom badge are for the whole window: beside a
        // previewed thread they show once, in the preview's status bar at the
        // window's right edge, not also in the list's.
        if let Some(TabKind::Search { view, preview, .. }) =
            self.tabs.get(self.active_tab).map(|t| &t.kind)
        {
            let beside = AppConfig::global(cx).preview_pane && preview.shown.is_some();
            view.update(cx, |list, _| list.window_status = !beside);
        }
        let active_body: AnyElement = match self.tabs.get(self.active_tab).map(|t| &t.kind) {
            Some(TabKind::Search { view, preview, .. }) if AppConfig::global(cx).preview_pane => {
                self.render_split(view, preview, cx)
            }
            Some(TabKind::Search { view, .. }) => div()
                .flex_1()
                .min_h_0()
                .size_full()
                .child(view.clone())
                .into_any_element(),
            Some(TabKind::Thread { view, .. } | TabKind::Attached { view, .. }) => div()
                .flex_1()
                .min_h_0()
                .size_full()
                .child(view.clone())
                .into_any_element(),
            Some(TabKind::Compose { view, .. }) => div()
                .flex_1()
                .min_h_0()
                .size_full()
                .child(view.clone())
                .into_any_element(),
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

        let mut container =
            div()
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
                .on_action(cx.listener(|this, _: &keymap::FocusSidebar, window, cx| {
                    this.sidebar.update(cx, |s, cx| s.focus_sidebar(window, cx));
                }))
                .on_action(cx.listener(|this, _: &keymap::TogglePreview, window, cx| {
                    this.toggle_preview(window, cx);
                }))
                .on_action(cx.listener(|this, _: &keymap::ToggleSidebar, window, cx| {
                    this.sidebar
                        .update(cx, |s, cx| s.toggle_collapsed(window, cx));
                }))
                .on_action(
                    cx.listener(|this, _: &keymap::SaveCurrentSearch, window, cx| {
                        this.open_save_current_search(window, cx);
                    }),
                )
                .on_action(cx.listener(|this, action: &keymap::SetTheme, window, cx| {
                    this.set_theme(&action.name, window, cx);
                }))
                .on_action(
                    cx.listener(|this, action: &keymap::OpenSavedSearch, window, cx| {
                        this.open_saved_search(action.query.clone(), false, window, cx);
                    }),
                )
                .on_action(cx.listener(|this, _: &keymap::NewSearchTab, window, cx| {
                    let q = this.default_new_tab_query(cx);
                    this.open_search_tab(q, true, window, cx);
                }))
                .on_action(cx.listener(|this, _: &keymap::ComposeNew, window, cx| {
                    this.open_compose_tab(ComposeStart::New, window, cx);
                }))
                .on_action(cx.listener(|this, _: &keymap::CloseTab, window, cx| {
                    let ix = this.active_tab;
                    this.close_tab_at(ix, window, cx);
                }))
                .on_action(cx.listener(|this, _: &keymap::NextTab, window, cx| {
                    this.step_tab(1, window, cx);
                }))
                .on_action(cx.listener(|this, _: &keymap::PrevTab, window, cx| {
                    this.step_tab(-1, window, cx);
                }))
                .on_action(cx.listener(|this, _: &keymap::SelectTab1, window, cx| {
                    this.select_tab(0, window, cx)
                }))
                .on_action(cx.listener(|this, _: &keymap::SelectTab2, window, cx| {
                    this.select_tab(1, window, cx)
                }))
                .on_action(cx.listener(|this, _: &keymap::SelectTab3, window, cx| {
                    this.select_tab(2, window, cx)
                }))
                .on_action(cx.listener(|this, _: &keymap::SelectTab4, window, cx| {
                    this.select_tab(3, window, cx)
                }))
                .on_action(cx.listener(|this, _: &keymap::SelectTab5, window, cx| {
                    this.select_tab(4, window, cx)
                }))
                .on_action(cx.listener(|this, _: &keymap::SelectTab6, window, cx| {
                    this.select_tab(5, window, cx)
                }))
                .on_action(cx.listener(|this, _: &keymap::SelectTab7, window, cx| {
                    this.select_tab(6, window, cx)
                }))
                .on_action(cx.listener(|this, _: &keymap::SelectTab8, window, cx| {
                    this.select_tab(7, window, cx)
                }))
                .on_action(cx.listener(|this, _: &keymap::SelectTab9, window, cx| {
                    this.select_tab(8, window, cx)
                }))
                .on_action(cx.listener(|this, _: &keymap::TogglePerf, window, cx| {
                    this.toggle_perf(window, cx)
                }))
                .on_action(cx.listener(|this, _: &keymap::ToggleHelp, window, cx| {
                    if this.help_open {
                        this.close_help(window, cx);
                    } else {
                        this.open_help(window, cx);
                    }
                }))
                .on_action(cx.listener(|this, _: &keymap::UndoTag, window, cx| {
                    this.request_undo_last_tag(window, cx);
                }))
                .on_action(cx.listener(|this, _: &keymap::ZoomIn, window, cx| {
                    this.change_zoom(Some(zoom::ZOOM_STEP), window, cx);
                }))
                .on_action(cx.listener(|this, _: &keymap::ZoomOut, window, cx| {
                    this.change_zoom(Some(-zoom::ZOOM_STEP), window, cx);
                }))
                .on_action(cx.listener(|this, _: &keymap::ZoomReset, window, cx| {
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
                        .child(self.render_tab_bar(window, cx))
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
