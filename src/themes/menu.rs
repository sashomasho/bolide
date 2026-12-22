//! The status bar's theme button and menu.

use crate::keymap;

use super::*;

/// How a theme is listed in the status bar's menu: "Catppuccin Mocha".
pub fn label(name: &str) -> String {
    // The scheme's own name for its main variant.
    let name = name.strip_suffix("-night").unwrap_or(name);
    name.split('-')
        .map(|word| match word {
            "tokyonight" => "Tokyo Night".to_string(),
            "frappe" => "Frappé".to_string(),
            w => {
                let mut c = w.chars();
                c.next()
                    .map_or(String::new(), |f| f.to_uppercase().chain(c).collect())
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The status bar's theme menu: the system's light or dark, light, dark, the
/// built-in schemes, then the user's own, with a check by the one in use. Choosing one switches to it
/// and saves it (`SetTheme`).
pub fn menu(
    position: gpui_kit::Point<gpui_kit::Pixels>,
    cx: &gpui_kit::App,
) -> crate::menu::MenuRequest {
    use crate::menu::{MenuItem, MenuRun};
    let cfg = crate::config::AppConfig::global(cx);
    let current = cfg.theme.name();
    let item = |name: &str, label: String| {
        let name = name.to_string();
        MenuItem::Item {
            icon: if name == current { "check" } else { "" },
            label,
            shortcut: None,
            enabled: true,
            run: MenuRun::new(move |window, cx| {
                window.dispatch_action(Box::new(keymap::SetTheme { name: name.clone() }), cx);
            }),
        }
    };
    let mut items = vec![
        item("auto", "System (light or dark)".to_string()),
        item("light", "Light".to_string()),
        item("dark", "Dark".to_string()),
        MenuItem::Separator,
    ];
    items.extend(PALETTES.iter().map(|p| item(&p.name, label(&p.name))));
    if !cfg.user_themes.is_empty() {
        items.push(MenuItem::Separator);
        items.extend(
            cfg.user_themes
                .iter()
                .map(|p| item(&p.name, label(&p.name))),
        );
    }
    crate::menu::MenuRequest {
        position,
        header: Some("Theme".to_string()),
        items,
    }
}

/// The status bar's theme button, which opens `menu` through `open`.
pub fn status_button(
    id: &'static str,
    open: impl Fn(crate::menu::MenuRequest, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
    cx: &gpui_kit::App,
) -> impl gpui_kit::IntoElement {
    use gpui_kit::component::{ActiveTheme, tooltip::Tooltip};
    use gpui_kit::*;
    let theme = cx.theme();
    let (muted, fg, hover_bg) = (theme.muted_foreground, theme.foreground, theme.muted);
    div()
        .id(id)
        .flex()
        .items_center()
        .px_1()
        .rounded_sm()
        .text_color(muted)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).text_color(fg))
        .tooltip(|window, cx| Tooltip::new("Theme").build(window, cx))
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            cx.stop_propagation();
            let req = menu(event.position, cx);
            open(req, window, cx);
        })
        .child(crate::icons::lucide_icon("palette").size_3p5())
}
