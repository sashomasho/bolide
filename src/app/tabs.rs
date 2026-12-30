//! Workspace tabs: search, thread and compose tabs, and the tab bar.

use crate::{
    APP_NAME,
    compose_view::{ComposeEvent, ComposeInit, ComposeView},
    config::{AppConfig, SavedSearch},
    icons::{effective_search_icon, lucide_icon},
    mail::attachments,
    mail::autosave,
    mail::compose::ComposeStart,
    mail::notmuch_db::{self},
    perf,
    thread_list::{ThreadListEvent, ThreadListView},
    thread_view::{ThreadView, ThreadViewEvent},
};
use gpui_kit::{
    AnyElement, App, AppContext, Context, Decorations, Entity, FontWeight, Hsla,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window,
    assets::IconName,
    component::{ActiveTheme, Icon, tooltip::Tooltip},
    div, linear_color_stop, linear_gradient,
    prelude::FluentBuilder,
    rems, transparent_black,
};

use super::*;
use std::path::PathBuf;

pub(super) enum TabKind {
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
    /// An email attached to a message, read-only. Not a `Thread`, so that
    /// nothing done to those can reach it.
    Attached {
        view: Entity<ThreadView>,
        subject: String,
        /// The message's file, and which of its attachments this is.
        source: (PathBuf, usize),
        /// The tab it was opened from, to return to.
        opener: Option<u64>,
        _sub: Subscription,
    },
    Compose {
        view: Entity<ComposeView>,
        title: String,
        _sub: Subscription,
    },
}

pub(super) struct WorkspaceTab {
    pub(super) id: u64,
    pub(super) kind: TabKind,
}

impl WorkspaceTab {
    pub(super) fn label(&self) -> &str {
        match &self.kind {
            TabKind::Search { query, .. } => {
                let q = query.trim();
                if q.is_empty() { "*" } else { q }
            }
            TabKind::Thread { subject, .. } | TabKind::Attached { subject, .. } => subject,
            TabKind::Compose { title, .. } => title,
        }
    }

    /// The saved search this tab shows, if its query is one.
    fn saved_search<'a>(&self, cx: &'a App) -> Option<&'a SavedSearch> {
        let TabKind::Search { query, .. } = &self.kind else {
            return None;
        };
        let query = match query.trim() {
            "" => "*",
            q => q,
        };
        AppConfig::global(cx)
            .effective_searches()
            .iter()
            .find(|s| s.query.trim() == query)
    }

    pub(super) fn is_search(&self) -> bool {
        matches!(self.kind, TabKind::Search { .. })
    }

    fn is_attached(&self) -> bool {
        matches!(self.kind, TabKind::Attached { .. })
    }

    fn is_compose(&self) -> bool {
        matches!(self.kind, TabKind::Compose { .. })
    }
}

impl AppView {
    fn alloc_tab_id(&mut self) -> u64 {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        id
    }

    /// Keep the window's title on the active tab, under the name its tab shows.
    /// Called on every render, so it follows tab switches, renamed searches
    /// and edited subjects alike; the platform only hears of changes.
    pub(super) fn sync_window_title(&mut self, window: &mut Window, cx: &App) {
        let title: &str = match self.tabs.get(self.active_tab) {
            Some(tab) => tab
                .saved_search(cx)
                .map_or_else(|| tab.label(), |search| search.name.as_str()),
            None => "",
        };
        if self.window_title != title {
            let app_title = if title.is_empty() {
                APP_NAME.to_string()
            } else {
                format!("{APP_NAME} — {title}")
            };
            window.set_window_title(&app_title);
            self.window_title = title.to_string();
        }
    }

    /// Every open thread view: thread tabs and the search tabs' previews.
    pub(super) fn thread_views(&self) -> Vec<Entity<ThreadView>> {
        self.tabs
            .iter()
            .filter_map(|tab| match &tab.kind {
                TabKind::Thread { view, .. } | TabKind::Attached { view, .. } => Some(view.clone()),
                TabKind::Search { preview, .. } => preview.shown.as_ref().map(|p| p.view.clone()),
                TabKind::Compose { .. } => None,
            })
            .collect()
    }

    pub(super) fn focus_active_tab(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(self.active_tab) else {
            return;
        };
        match &tab.kind {
            TabKind::Search { view, .. } => {
                view.update(cx, |list, cx| list.focus_list(window, cx));
            }
            TabKind::Thread { view, .. } | TabKind::Attached { view, .. } => {
                view.update(cx, |t, cx| t.focus_thread(window, cx));
            }
            TabKind::Compose { view, .. } => {
                view.update(cx, |c, cx| c.focus(window, cx));
            }
        }
    }

    pub(super) fn default_new_tab_query(&self, cx: &App) -> String {
        if let Some(TabKind::Search { query, .. }) = self.tabs.get(self.active_tab).map(|t| &t.kind)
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

    pub(super) fn open_search_tab(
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
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id)
                        && let TabKind::Search { query: q, .. } = &mut tab.kind
                    {
                        *q = query.clone();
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

    pub(super) fn open_saved_search(
        &mut self,
        query: String,
        new_tab: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !new_tab
            && let Some(existing_ix) = self.tabs.iter().position(|t| match &t.kind {
                TabKind::Search { query: q, .. } => q.trim() == query.trim(),
                _ => false,
            })
        {
            self.active_tab = existing_ix;
            self.focus_active_tab(window, cx);
            self.sync_sidebar_active_query(cx);
            cx.notify();
            return;
        }
        self.open_search_tab(query, false, window, cx);
    }

    pub(super) fn select_tab(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix >= self.tabs.len() || ix == self.active_tab {
            return;
        }
        self.active_tab = ix;
        self.focus_active_tab(window, cx);
        self.sync_sidebar_active_query(cx);
        cx.notify();
    }

    pub(super) fn step_tab(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        let len = self.tabs.len();
        if len <= 1 {
            return;
        }
        let next = ((self.active_tab as isize + delta).rem_euclid(len as isize)) as usize;
        self.select_tab(next, window, cx);
    }

    pub(super) fn close_tab_at(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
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
            // When closing a thread tab, jump back to the search tab that opened it if still open,
            // and from an attached email to the message it is attached to.
            let return_ix = match &removed.kind {
                TabKind::Thread { source_list, .. } => source_list.upgrade().and_then(|src| {
                    self.tabs.iter().position(|t| match &t.kind {
                        TabKind::Search { view, .. } => view.entity_id() == src.entity_id(),
                        _ => false,
                    })
                }),
                TabKind::Attached { opener, .. } => {
                    self.tabs.iter().position(|t| Some(t.id) == *opener)
                }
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

    pub(super) fn close_tab_by_id(
        &mut self,
        tab_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.tabs.iter().position(|t| t.id == tab_id) {
            self.close_tab_at(ix, window, cx);
        }
    }

    fn force_close_tab_by_id(&mut self, tab_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.tabs.iter().position(|t| t.id == tab_id) {
            self.force_close_tab_at(ix, window, cx);
        }
    }

    pub(super) fn open_compose_tab(
        &mut self,
        start: ComposeStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_compose_tab_with(ComposeInit::Fresh(start), window, cx);
    }

    pub(super) fn flush_compose_autosaves(&mut self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            if let TabKind::Compose { view, .. } = &tab.kind {
                view.update(cx, |compose, cx| compose.flush_autosave_sync(cx));
            }
        }
    }

    pub(super) fn recover_autosaved_drafts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id)
                        && let TabKind::Compose { title: t, .. } = &mut tab.kind
                    {
                        *t = title.clone();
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

    pub(super) fn active_search_queries(&self) -> Vec<String> {
        let mut seen = std::collections::BTreeSet::new();
        let mut out = Vec::new();
        for tab in &self.tabs {
            if let TabKind::Search { query, .. } = &tab.kind
                && seen.insert(query.clone())
            {
                out.push(query.clone());
            }
        }
        out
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
    pub(super) fn subscribe_thread_view(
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
            move |this, view, event: &ThreadViewEvent, window, cx| match event {
                _ if view.read(cx).refuses(event) => this.show_toast(
                    "This email is only an attachment, not in your mailbox".into(),
                    false,
                    cx,
                ),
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
            .unwrap_or_else(WeakEntity::new_invalid);

        let tab_id = self.alloc_tab_id();
        match self.build_thread_tab_kind(tab_id, thread_id, source_list, window, cx) {
            Ok(kind) => {
                let insert_ix = (self.active_tab + 1).min(self.tabs.len());
                self.tabs
                    .insert(insert_ix, WorkspaceTab { id: tab_id, kind });
                self.active_tab = insert_ix;
                cx.notify();
            }
            Err(err) => {
                self.show_toast(
                    format!("Could not open thread {thread_id}: {err:#}"),
                    true,
                    cx,
                );
            }
        }
    }

    /// Open attachment `index` of a message, an email, in a read-only tab.
    pub(super) fn open_attached_email(
        &mut self,
        message_path: PathBuf,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = (message_path, index);
        let open = self
            .tabs
            .iter()
            .position(|t| matches!(&t.kind, TabKind::Attached { source: s, .. } if *s == source));
        if let Some(ix) = open {
            self.attachment_modal = None;
            self.select_tab(ix, window, cx);
            // Already the active one: the modal had the focus.
            self.focus_active_tab(window, cx);
            cx.notify();
            return;
        }
        let opener = self.tabs.get(self.active_tab).map(|t| t.id);
        cx.spawn_in(window, async move |this, cx| {
            let (path, index) = source.clone();
            let res = cx
                .background_executor()
                .spawn(async move { attachments::attached_email(&path, index) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| match res {
                Ok((detail, outer)) => {
                    this.attachment_modal = None;
                    let subject = detail.subject.clone();
                    let use_tv = this.default_use_textview;
                    let view = cx.new(|cx| ThreadView::attached(detail, outer, use_tv, window, cx));
                    let tab_id = this.alloc_tab_id();
                    let sub = this.subscribe_thread_view(&view, tab_id, false, window, cx);
                    let ix = (this.active_tab + 1).min(this.tabs.len());
                    this.tabs.insert(
                        ix,
                        WorkspaceTab {
                            id: tab_id,
                            kind: TabKind::Attached {
                                view,
                                subject,
                                source,
                                opener,
                                _sub: sub,
                            },
                        },
                    );
                    this.active_tab = ix;
                    this.sync_sidebar_active_query(cx);
                    cx.notify();
                }
                Err(err) => {
                    this.show_toast(format!("Could not open the email: {err:#}"), true, cx);
                }
            });
        })
        .detach();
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
        let Some(next_id) =
            list_entity.update(cx, |list, cx| list.step_and_get_thread_id(delta, cx))
        else {
            return;
        };

        match self.build_thread_tab_kind(tab_id, &next_id, source_list, window, cx) {
            Ok(kind) => {
                self.tabs[ix].kind = kind;
                cx.notify();
            }
            Err(err) => {
                self.show_toast(
                    format!("Could not open thread {next_id}: {err:#}"),
                    true,
                    cx,
                );
            }
        }
    }

    /// Close the tabs other than `keep` (right of it only, with `right_only`).
    /// Compose tabs stay: they may hold unsaved text.
    pub(super) fn close_other_tabs(
        &mut self,
        keep: u64,
        right_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self.tabs.iter().position(|t| t.id == keep) else {
            return;
        };
        let doomed: Vec<u64> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(i, t)| {
                t.id != keep
                    && (!right_only || *i > at)
                    && !matches!(t.kind, TabKind::Compose { .. })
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

    pub(super) fn render_tab_bar(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // Read on every render: the compositor may settle or change these
        // after the window opens.
        let client_decorated = matches!(window.window_decorations(), Decorations::Client { .. });
        let controls = window.window_controls();
        let (max_icon, max_tip) = if window.is_maximized() {
            ("window-restore", "Restore")
        } else {
            ("window-maximize", "Maximize")
        };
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
        // The sidebar's hairline, nudged toward the text color to stand out
        // on the darker bar: it outlines the active tab and runs along the
        // bar's bottom on either side of it.
        let hairline = theme.border.blend(fg.opacity(0.15));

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
            let (title, tab_icon): (&str, AnyElement) = if tab.is_search() {
                let (display_name, icon_name) = match tab.saved_search(cx) {
                    Some(s) => {
                        let ic = effective_search_icon(s.icon.as_deref(), &s.name, &s.query);
                        (s.name.as_str(), ic)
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
            } else if tab.is_compose() || tab.is_attached() {
                let icon = if tab.is_attached() {
                    "paperclip"
                } else {
                    "pen-line"
                };
                (
                    raw_title,
                    lucide_icon(icon)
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
            // What the tab looks like under the pointer, opaque, so the close
            // button's fade can cover the end of the title.
            let hover_fill = if active {
                bg_active
            } else {
                bg_bar.blend(bg_inactive_hover)
            };
            let tab_num = (ix < 9).then(|| (ix + 1).to_string());

            let pill = div()
                .id(("workspace-tab", tab_id as usize))
                .group(group_name.clone())
                .relative()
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
                // Every tab has the border so switching tabs moves nothing;
                // only the active one shows it.
                .border_t_1()
                .border_l_1()
                .border_r_1()
                .border_color(if active {
                    hairline
                } else {
                    transparent_black()
                })
                .bg(if active {
                    bg_active
                } else {
                    transparent_black()
                })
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
                        .child(title.to_string()),
                )
                .when(can_close, |el| {
                    // Over the title's end, not beside it: hidden until the tab
                    // is hovered, then the title fades out under the button.
                    let fade = linear_gradient(
                        90.0,
                        linear_color_stop(hover_fill.opacity(0.0), 0.0),
                        linear_color_stop(hover_fill, 0.55),
                    );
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
                    el.child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right_0()
                            .flex()
                            .items_center()
                            .pl_10()
                            .pr_3()
                            .rounded_tr_lg()
                            .bg(fade)
                            .invisible()
                            .group_hover(group_name, |s| s.visible())
                            .child(close_btn),
                    )
                });

            // The bar's bottom line, again over this tab's own background, so
            // a hover doesn't hide it. Past the side borders, in case they
            // inset absolute children.
            let pill = pill.when(!active, |el| {
                el.child(
                    div()
                        .absolute()
                        .left(px(-1.0))
                        .right(px(-1.0))
                        .bottom_0()
                        .h(px(1.0))
                        .bg(hairline),
                )
            });
            tabs_row = tabs_row.child(pill);
        }

        div()
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .w_full()
            .px_2()
            .pt_1p5()
            .bg(bg_bar)
            // Under the tabs, which paint over it: the active tab's background
            // hides it there, so the outline opens into the toolbar below.
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(1.0))
                    .bg(hairline),
            )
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
            .child(
                // The empty stretch drags the window, and maximizes it on a
                // double click, when no title bar does; it keeps some width
                // however many tabs are open.
                div().flex_1().self_stretch().when(client_decorated, |el| {
                    el.min_w(rems(3.0))
                        .on_mouse_down(MouseButton::Left, move |event, window, _| {
                            // Not on_click: the compositor takes the pointer for
                            // the move, so the release may never arrive.
                            if event.click_count == 2 && controls.maximize {
                                window.zoom_window();
                            } else {
                                window.start_window_move();
                            }
                        })
                }),
            )
            .when(client_decorated && controls.minimize, |el| {
                el.child(window_button(
                    "minimize-button",
                    "window-minimize",
                    "Minimize",
                    |window, _| window.minimize_window(),
                    cx,
                ))
            })
            .when(client_decorated && controls.maximize, |el| {
                el.child(window_button(
                    "maximize-button",
                    max_icon,
                    max_tip,
                    |window, _| window.zoom_window(),
                    cx,
                ))
            })
            .when(client_decorated, |el| {
                el.child(window_button(
                    "close-button",
                    "window-close",
                    "Close",
                    |_, cx| cx.quit(),
                    cx,
                ))
            })
    }
}

/// One of the tab bar's window buttons, shown when there is no system title bar.
fn window_button(
    id: &'static str,
    icon: &'static str,
    tip: &'static str,
    run: fn(&mut Window, &mut App),
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let (hover_bg, hover_fg) = (theme.secondary.opacity(0.55), theme.primary);
    div()
        .id(id)
        .mb_1()
        .p_1p5()
        .rounded_md()
        .flex()
        .items_center()
        .justify_center()
        .text_color(theme.muted_foreground)
        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
        .cursor_pointer()
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .on_click(move |_, window, cx| run(window, cx))
        .child(lucide_icon(icon).size_4())
}
