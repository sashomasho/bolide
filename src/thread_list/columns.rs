//! Resizable list columns: dragging their edges and saving the widths.

use crate::config::{AppConfig, DEFAULT_AUTHORS_WIDTH_PX, DEFAULT_DATE_WIDTH_PX, DatePosition};
use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::FluentBuilder;

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ResizeColumn {
    Date,
    Authors,
}

impl ResizeColumn {
    fn config_key(self) -> &'static str {
        match self {
            ResizeColumn::Date => "date-width",
            ResizeColumn::Authors => "authors-width",
        }
    }

    fn default_width(self) -> u32 {
        match self {
            ResizeColumn::Date => DEFAULT_DATE_WIDTH_PX,
            ResizeColumn::Authors => DEFAULT_AUTHORS_WIDTH_PX,
        }
    }

    fn clamp(self, px: i32) -> u32 {
        match self {
            ResizeColumn::Date => px.clamp(48, 200) as u32,
            ResizeColumn::Authors => px.clamp(120, 560) as u32,
        }
    }

    fn read_width(self, cfg: &AppConfig) -> u32 {
        match self {
            ResizeColumn::Date => cfg.date_width_px,
            ResizeColumn::Authors => cfg.authors_width_px,
        }
    }

    fn write_width(self, cfg: &mut AppConfig, width_px: u32) {
        match self {
            ResizeColumn::Date => cfg.date_width_px = width_px,
            ResizeColumn::Authors => cfg.authors_width_px = width_px,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ColumnDrag {
    column: ResizeColumn,
    start_x: Pixels,
    start_width_px: u32,
}

impl ThreadListView {
    fn start_or_reset_column_drag(
        &mut self,
        column: ResizeColumn,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        if event.click_count >= 2 {
            self.active_drag = None;
            let default_w = column.default_width();
            column.write_width(cx.global_mut::<AppConfig>(), default_w);
            cx.emit(ThreadListEvent::PersistDisplayWidth {
                key: column.config_key(),
                width_px: default_w,
            });
            cx.notify();
            return;
        }
        let start_width_px = column.read_width(AppConfig::global(cx));
        self.active_drag = Some(ColumnDrag {
            column,
            start_x: event.position.x,
            start_width_px,
        });
        cx.notify();
    }

    pub(super) fn update_column_drag(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.active_drag else {
            return;
        };
        if !event.dragging() {
            self.finish_column_drag(cx);
            return;
        }
        let rem_px: f32 = window.rem_size().into();
        let scale = if rem_px > 0.0 { 16.0 / rem_px } else { 1.0 };
        let mut dx_screen: f32 = (event.position.x - drag.start_x).into();
        // A date column at the row's end grows leftwards (its handle is on its left edge).
        if drag.column == ResizeColumn::Date
            && AppConfig::global(cx).date_position == DatePosition::End
        {
            dx_screen = -dx_screen;
        }
        let next_w = drag
            .column
            .clamp(drag.start_width_px as i32 + (dx_screen * scale).round() as i32);
        let cur_w = drag.column.read_width(AppConfig::global(cx));
        if next_w != cur_w {
            drag.column
                .write_width(cx.global_mut::<AppConfig>(), next_w);
            cx.notify();
        }
    }

    pub(super) fn finish_column_drag(&mut self, cx: &mut Context<Self>) {
        if let Some(drag) = self.active_drag.take() {
            let final_w = drag.column.read_width(AppConfig::global(cx));
            if final_w != drag.start_width_px {
                cx.emit(ThreadListEvent::PersistDisplayWidth {
                    key: drag.column.config_key(),
                    width_px: final_w,
                });
            }
            cx.notify();
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_resize_handle(
        &self,
        id: &'static str,
        group: &'static str,
        column: ResizeColumn,
        center_rem: f32,
        from_right: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let accent = cx.theme().list_active_border;
        let dragging = self.active_drag.is_some_and(|drag| drag.column == column);
        let rem_px: f32 = window.rem_size().into();
        let edge_px = px(center_rem * rem_px - 4.0);

        div()
            .id(id)
            .group(group)
            .absolute()
            .top_0()
            .bottom_0()
            .map(|el| {
                if from_right {
                    el.right(edge_px)
                } else {
                    el.left(edge_px)
                }
            })
            .w(px(8.0))
            .cursor_col_resize()
            .flex()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.start_or_reset_column_drag(column, event, cx);
                }),
            )
            .child(
                div()
                    .w(px(2.0))
                    .h_full()
                    .bg(if dragging {
                        accent
                    } else {
                        transparent_black()
                    })
                    .group_hover(group, move |s| {
                        s.bg(if dragging {
                            accent
                        } else {
                            accent.opacity(0.6)
                        })
                    }),
            )
    }
}
