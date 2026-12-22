//! Context menus asked for by the views (thread list rows, ...) and shown by
//! `AppView`'s menu overlay. Each item runs a function of its own, and shows
//! the key of the same action, as configured.

use gpui_kit::*;
use std::rc::Rc;

/// What a menu item does when chosen (after the menu closed and focus went back).
#[derive(Clone)]
pub struct MenuRun(pub Rc<dyn Fn(&mut Window, &mut App)>);

impl MenuRun {
    pub fn new(f: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        Self(Rc::new(f))
    }
}

impl std::fmt::Debug for MenuRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MenuRun")
    }
}

#[derive(Clone, Debug)]
pub enum MenuItem {
    Item {
        icon: &'static str,
        label: String,
        shortcut: Option<SharedString>,
        enabled: bool,
        run: MenuRun,
    },
    Separator,
}

/// A menu to open at `position` (window coordinates).
#[derive(Clone, Debug)]
pub struct MenuRequest {
    pub position: Point<Pixels>,
    pub header: Option<String>,
    pub items: Vec<MenuItem>,
}

/// The key bound to `action` where `focus` is (else where the focus is now),
/// as shown in menus and help ("S", "Enter", "Ctrl+W", "g g").
pub fn shortcut(
    window: &Window,
    action: &dyn Action,
    focus: Option<&FocusHandle>,
) -> Option<SharedString> {
    let binding = focus
        .and_then(|f| window.highest_precedence_binding_for_action_in(action, f))
        .or_else(|| window.highest_precedence_binding_for_action(action))?;
    let keys: Vec<String> = binding
        .keystrokes()
        .iter()
        .map(|k| key_label(k.modifiers(), k.key()))
        .collect();
    Some(keys.join(" ").into())
}

fn key_label(m: &Modifiers, key: &str) -> String {
    let mut out = String::new();
    if m.control {
        out.push_str("Ctrl+");
    }
    if m.alt {
        out.push_str("Alt+");
    }
    if m.platform {
        out.push_str(if cfg!(target_os = "macos") {
            "Cmd+"
        } else {
            "Super+"
        });
    }
    let named = match key {
        "enter" => Some("Enter"),
        "escape" => Some("Esc"),
        "tab" => Some("Tab"),
        "space" => Some("Space"),
        "backspace" => Some("Backspace"),
        "delete" => Some("Del"),
        "up" => Some("↑"),
        "down" => Some("↓"),
        "left" => Some("←"),
        "right" => Some("→"),
        "pageup" => Some("PgUp"),
        "pagedown" => Some("PgDn"),
        "home" => Some("Home"),
        "end" => Some("End"),
        _ => None,
    };
    let single = key.chars().count() == 1;
    match named {
        Some(n) => {
            if m.shift {
                out.push_str("Shift+");
            }
            out.push_str(n);
        }
        // Shift with a letter: the capital ("S"), as in the help screen.
        None if single && m.shift && !m.control && !m.alt && !m.platform => {
            out.push_str(&key.to_uppercase());
        }
        None => {
            if m.shift {
                out.push_str("Shift+");
            }
            if single && !out.is_empty() {
                out.push_str(&key.to_uppercase());
            } else {
                out.push_str(key);
            }
        }
    }
    out
}

/// Separators only between items: none at the ends, none doubled.
pub fn tidy(items: Vec<MenuItem>) -> Vec<MenuItem> {
    let mut out: Vec<MenuItem> = Vec::with_capacity(items.len());
    for it in items {
        let sep = matches!(it, MenuItem::Separator);
        if sep && matches!(out.last(), None | Some(MenuItem::Separator)) {
            continue;
        }
        out.push(it);
    }
    if matches!(out.last(), Some(MenuItem::Separator)) {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Modifiers, key_label};

    #[test]
    fn key_labels() {
        let m = |control, shift| Modifiers {
            control,
            shift,
            ..Default::default()
        };
        assert_eq!(key_label(&m(false, true), "s"), "S");
        assert_eq!(key_label(&m(false, false), "a"), "a");
        assert_eq!(key_label(&m(true, false), "w"), "Ctrl+W");
        assert_eq!(key_label(&m(false, false), "enter"), "Enter");
        assert_eq!(key_label(&m(true, true), "tab"), "Ctrl+Shift+Tab");
        assert_eq!(key_label(&m(false, false), "*"), "*");
    }
}
