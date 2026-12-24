//! The preview pane beside a search tab's thread list.

use crate::{
    config::{self, AppConfig},
    mail::notmuch_db::{self},
    perf,
    thread_list::ThreadListView,
    thread_view::ThreadView,
};
use config_reload::config_file_stamp;
use gpui_kit::{App, AppContext, Context, Entity, Focusable, Subscription, Task, Window};
use std::time::Duration;

use super::*;

/// Wait after the list cursor stops before loading the preview, so holding
/// `j` doesn't load every thread it passes.
const PREVIEW_DEBOUNCE: Duration = Duration::from_millis(120);

/// The preview pane beside a search tab's list (`[display] preview-pane`).
#[derive(Default)]
pub(super) struct PreviewPane {
    /// The thread the list cursor is on: loading, or shown.
    wanted: Option<String>,
    pub(super) shown: Option<PreviewThread>,
    /// Move focus into the preview once `wanted` shows (Enter came first).
    focus_when_shown: bool,
    pub(super) load_task: Option<Task<()>>,
    /// Marks the shown thread read after `preview-read-delay`.
    read_task: Option<Task<()>>,
}

pub(super) struct PreviewThread {
    pub(super) view: Entity<ThreadView>,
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

impl AppView {
    fn preview_mut(&mut self, tab_id: u64) -> Option<(&Entity<ThreadListView>, &mut PreviewPane)> {
        self.tabs
            .iter_mut()
            .find(|t| t.id == tab_id)
            .and_then(|t| match &mut t.kind {
                TabKind::Search { view, preview, .. } => Some((&*view, preview)),
                _ => None,
            })
    }

    /// Make a search tab's preview follow its list cursor (debounced).
    pub(super) fn sync_preview(
        &mut self,
        tab_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        if preview
            .shown
            .as_ref()
            .is_some_and(|p| p.thread_id == thread_id)
        {
            // Back on the thread already shown (e.g. `j` then `k`).
            preview.load_task = None;
            let unread = preview
                .shown
                .as_ref()
                .is_some_and(|p| p.view.read(cx).has_unread());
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
                self.show_toast(
                    format!("Could not preview thread {thread_id}: {err:#}"),
                    true,
                    cx,
                );
                cx.notify();
                return;
            }
        };
        // Stepping with J/K inside the preview keeps focus there.
        let take_focus =
            preview.has_focus(window, cx) || std::mem::take(&mut preview.focus_when_shown);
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
    fn schedule_preview_read(
        &mut self,
        tab_id: u64,
        thread_id: String,
        unread: bool,
        cx: &mut Context<Self>,
    ) {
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
    pub(super) fn enter_preview(
        &mut self,
        tab_id: u64,
        thread_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
    pub(super) fn focus_preview_list(
        &mut self,
        tab_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((list, _)) = self.preview_mut(tab_id) {
            list.clone().update(cx, |l, cx| l.focus_list(window, cx));
        }
    }

    /// `J` / `K` in the preview: move the list cursor; the preview follows.
    pub(super) fn step_preview(&mut self, tab_id: u64, delta: isize, cx: &mut Context<Self>) {
        if let Some((list, _)) = self.preview_mut(tab_id) {
            list.clone().update(cx, |l, cx| {
                l.step_and_get_thread_id(delta, cx);
            });
        }
    }

    /// Show or drop every search tab's preview after `preview-pane` changed.
    pub(super) fn refresh_previews(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on = AppConfig::global(cx).preview_pane;
        let mut refocus = None;
        let ids: Vec<u64> = self
            .tabs
            .iter()
            .filter(|t| t.is_search())
            .map(|t| t.id)
            .collect();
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

    pub(super) fn toggle_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
}
