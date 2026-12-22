//! Resizable layout: sidebar width and the list/preview split.

use crate::{
    config::{self, AppConfig, DEFAULT_SIDEBAR_WIDTH_PX},
    thread_list::ThreadListView,
};
use gpui_kit::{
    AnyElement, Context, Entity, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement, Styled, Window, component::ActiveTheme, div, px, relative, rems,
};

use super::*;

impl AppView {
    pub(super) fn persist_display_width(
        &mut self,
        key: &str,
        width_px: u32,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn start_or_reset_sidebar_drag(
        &mut self,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn update_sidebar_drag(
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
            cx.global_mut::<AppConfig>().preview_list_width_px =
                config::DEFAULT_PREVIEW_LIST_WIDTH_PX;
            self.persist_display_width(
                "preview-list-width",
                config::DEFAULT_PREVIEW_LIST_WIDTH_PX,
                cx,
            );
            return;
        }
        let start_w = AppConfig::global(cx).preview_list_width_px;
        self.split_drag = Some((event.position.x, start_w));
        cx.notify();
    }

    pub(super) fn update_split_drag(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn finish_split_drag(&mut self, cx: &mut Context<Self>) {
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
    pub(super) fn render_split(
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

    pub(super) fn finish_sidebar_drag(&mut self, cx: &mut Context<Self>) {
        if let Some((_, start_w)) = self.sidebar_drag.take() {
            let final_w = AppConfig::global(cx).sidebar_width_px;
            if final_w != start_w {
                self.persist_display_width("sidebar-width", final_w, cx);
            } else {
                cx.notify();
            }
        }
    }
}
