//! Icon toolbars that fit their width: the buttons that fit are shown, the
//! rest go into a "⋯" menu (opened through the app's context-menu overlay).
//!
//! A view describes its buttons as [`Tool`]s, measures the room it has with
//! [`width_probe`], and draws them with [`render`].

use crate::config::AppConfig;
use crate::icons::lucide_icon;
use crate::keymap;
use crate::menu::{MenuItem, MenuRequest, MenuRun};
use gpui_kit::component::{ActiveTheme, tooltip::Tooltip};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;

/// Button width (`w_7`), in rems.
const BUTTON_REM: f32 = 1.75;
/// Gap between toolbar items (`gap_0p5`), in rems.
const GAP_REM: f32 = 0.125;
/// A separator: 1px line plus `mx_1` each side, in rems (the line counted as 1/16).
const SEP_REM: f32 = 0.5625;

pub struct ToolButton {
    pub id: &'static str,
    pub icon: &'static str,
    /// Tooltip, and the label in the overflow menu.
    pub label: String,
    pub active: bool,
    pub enabled: bool,
    pub run: MenuRun,
}

pub enum Tool {
    Button(ToolButton),
    Sep,
}

impl Tool {
    pub fn button(
        id: &'static str,
        icon: &'static str,
        label: impl Into<String>,
        active: bool,
        enabled: bool,
        run: MenuRun,
    ) -> Self {
        Tool::Button(ToolButton {
            id,
            icon,
            label: label.into(),
            active,
            enabled,
            run,
        })
    }

    fn width_rem(&self) -> f32 {
        match self {
            Tool::Button(_) => BUTTON_REM,
            Tool::Sep => SEP_REM,
        }
    }
}

/// Width of `tools` laid out in a row, in rems.
pub fn row_rem(tools: &[Tool]) -> f32 {
    let items: f32 = tools.iter().map(Tool::width_rem).sum();
    items + GAP_REM * tools.len().saturating_sub(1) as f32
}

/// Split `tools` into those shown in `avail_rem` and those that go into the
/// overflow menu (from the end), leaving room for the "⋯" button when any do.
/// `None` (width not measured yet) shows them all.
pub fn split(mut tools: Vec<Tool>, avail_rem: Option<f32>) -> (Vec<Tool>, Vec<Tool>) {
    let Some(avail) = avail_rem else {
        return (tools, Vec::new());
    };
    if row_rem(&tools) <= avail {
        return (tools, Vec::new());
    }
    let budget = avail - BUTTON_REM - GAP_REM;
    let mut used = 0.0;
    let mut keep = 0;
    for (ix, tool) in tools.iter().enumerate() {
        let w = tool.width_rem() + if ix > 0 { GAP_REM } else { 0.0 };
        if used + w > budget {
            break;
        }
        used += w;
        keep = ix + 1;
    }
    let mut rest = tools.split_off(keep);
    while matches!(tools.last(), Some(Tool::Sep)) {
        tools.pop();
    }
    while matches!(rest.first(), Some(Tool::Sep)) {
        rest.remove(0);
    }
    (tools, rest)
}

/// Colors of a toolbar, from the theme.
#[derive(Clone, Copy)]
pub struct ToolbarColors {
    pub fg: Hsla,
    pub muted_fg: Hsla,
    pub hover_bg: Hsla,
    pub active_bg: Hsla,
    pub active_fg: Hsla,
    pub border: Hsla,
}

impl ToolbarColors {
    pub fn from_theme(cx: &App) -> Self {
        let theme = cx.theme();
        Self {
            fg: theme.foreground,
            muted_fg: theme.muted_foreground,
            hover_bg: theme.list_hover,
            active_bg: theme.list_active,
            active_fg: theme.list_active_border,
            border: theme.border,
        }
    }
}

fn icon_button(
    id: impl Into<ElementId>,
    icon: &'static str,
    tip: String,
    active: bool,
    enabled: bool,
    c: ToolbarColors,
) -> Stateful<Div> {
    let icon_color = if active { c.active_fg } else { c.muted_fg };
    div()
        .id(id)
        .w_7()
        .h_7()
        .rounded_md()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .bg(if active {
            c.active_bg
        } else {
            transparent_black()
        })
        .when(!enabled, |el| el.opacity(0.35))
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(move |s| {
                    s.bg(if active { c.active_bg } else { c.hover_bg })
                        .text_color(if active { c.active_fg } else { c.fg })
                })
                .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        })
        .child(lucide_icon(icon).size_4().text_color(icon_color))
}

/// Opens the overflow menu: given to [`render`] by the view, which passes the
/// request on to the app's context-menu overlay.
pub type OpenMenu = Rc<dyn Fn(MenuRequest, &mut Window, &mut App)>;

fn separator(c: ToolbarColors) -> Div {
    div().w(px(1.0)).h_4().mx_1().bg(c.border).flex_shrink_0()
}

/// The shown tools in a row, then a "⋯" button opening the overflowed ones
/// as a menu through `open_menu`.
pub fn render(
    shown: Vec<Tool>,
    overflow: Vec<Tool>,
    colors: ToolbarColors,
    open_menu: OpenMenu,
) -> Div {
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_0p5()
        .flex_shrink_0();
    for tool in shown {
        row = match tool {
            Tool::Sep => row.child(separator(colors)),
            Tool::Button(b) => {
                let run = b.run.clone();
                row.child(
                    icon_button(b.id, b.icon, b.label, b.active, b.enabled, colors)
                        .when(b.enabled, move |el| {
                            el.on_click(move |_, window, cx| (run.0)(window, cx))
                        }),
                )
            }
        };
    }
    if overflow.is_empty() {
        return row;
    }
    let items: Vec<MenuItem> = overflow
        .into_iter()
        .map(|tool| match tool {
            Tool::Sep => MenuItem::Separator,
            Tool::Button(b) => MenuItem::Item {
                icon: b.icon,
                label: b.label,
                shortcut: None,
                enabled: b.enabled,
                run: b.run,
            },
        })
        .collect();
    let items = Rc::new(items);
    row.child(
        icon_button(
            "toolbar-overflow",
            "ellipsis",
            "More actions".to_string(),
            false,
            true,
            colors,
        )
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            cx.stop_propagation();
            open_menu(
                MenuRequest {
                    position: event.position,
                    header: None,
                    items: crate::menu::tidy((*items).clone()),
                },
                window,
                cx,
            );
        }),
    )
}

/// The status bar's preview pane toggle, lit while the pane shows.
pub fn preview_status_button(id: &'static str, cx: &App) -> impl IntoElement {
    let on = AppConfig::global(cx).preview_pane;
    let theme = cx.theme();
    let (fg, hover_bg) = (theme.foreground, theme.muted);
    let color = if on {
        theme.primary
    } else {
        theme.muted_foreground
    };
    let tip = if on {
        "Hide the preview pane (Ctrl+\\)"
    } else {
        "Show a preview pane beside the list (Ctrl+\\)"
    };
    div()
        .id(id)
        .flex()
        .items_center()
        .px_1()
        .rounded_sm()
        .text_color(color)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).text_color(if on { color } else { fg }))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .on_click(|_, window, cx| {
            window.dispatch_action(Box::new(keymap::TogglePreview), cx);
        })
        .child(lucide_icon("panel-right").size_3p5())
}

/// An invisible element filling its parent that records the parent's width
/// in `width` after layout, and re-renders `view` when it changed.
pub fn width_probe(width: Rc<Cell<Option<Pixels>>>, view: EntityId) -> impl IntoElement {
    canvas(
        move |bounds, _window, cx| {
            if width.get() != Some(bounds.size.width) {
                width.set(Some(bounds.size.width));
                cx.notify(view);
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// `width` in rems, for [`split`].
pub fn to_rems(width: Option<Pixels>, window: &Window) -> Option<f32> {
    let rem: f32 = window.rem_size().into();
    width.map(|w| f32::from(w) / rem.max(1.0))
}

/// Beside the preview, the accent line along the bottom edge of the focused
/// pane's toolbar, over the toolbar's own 1px border: it shows which pane
/// keys go to and moves nothing. The toolbar must be `relative()`.
pub fn focus_line(cx: &App) -> Div {
    div()
        .absolute()
        .left_0()
        .right_0()
        .bottom(px(-1.0))
        .h(px(2.0))
        .bg(cx.theme().list_active_border)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buttons(n: usize) -> Vec<Tool> {
        (0..n)
            .map(|_| Tool::button("b", "x", "B", false, true, MenuRun::new(|_, _| {})))
            .collect()
    }

    fn count(tools: &[Tool]) -> (usize, usize) {
        let b = tools
            .iter()
            .filter(|t| matches!(t, Tool::Button(_)))
            .count();
        (b, tools.len() - b)
    }

    #[::core::prelude::v1::test]
    fn everything_fits_or_is_unmeasured() {
        let (shown, rest) = split(buttons(4), None);
        assert_eq!((shown.len(), rest.len()), (4, 0));
        // 4 buttons and 3 gaps.
        let (shown, rest) = split(buttons(4), Some(4.0 * BUTTON_REM + 3.0 * GAP_REM));
        assert_eq!((shown.len(), rest.len()), (4, 0));
    }

    #[::core::prelude::v1::test]
    fn the_end_overflows_leaving_room_for_the_more_button() {
        // Room for 3 buttons: 2 shown plus "⋯".
        let avail = 3.0 * BUTTON_REM + 2.0 * GAP_REM;
        let (shown, rest) = split(buttons(6), Some(avail));
        assert_eq!(shown.len(), 2);
        assert_eq!(rest.len(), 4);
    }

    #[::core::prelude::v1::test]
    fn separators_never_dangle_at_the_cut() {
        let mut tools = buttons(2);
        tools.push(Tool::Sep);
        tools.extend(buttons(3));
        // Room for the 2 buttons, the separator, and "⋯" (not a third button).
        let avail = 3.0 * BUTTON_REM + SEP_REM + 3.0 * GAP_REM + 0.1;
        let (shown, rest) = split(tools, Some(avail));
        assert_eq!(
            count(&shown),
            (2, 0),
            "the separator before the cut is dropped"
        );
        assert_eq!(count(&rest), (3, 0), "and none leads the menu");
    }
}
