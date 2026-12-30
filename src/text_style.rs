//! How message text is drawn in a `TextView`.

use crate::config::AppConfig;
use gpui_kit::base::TextSelection;
use gpui_kit::component::{ActiveTheme, text::TextViewStyle};
use gpui_kit::{
    App, ClipboardItem, Div, SharedString, StyleRefinement, Styled, Window, div, font, px, rems,
};
use std::sync::OnceLock;

/// An element for message text to go in, with its font: the one set
/// (`[display] text-font-family`), else a monospace one, which text written as
/// plain text is laid out for. Text `converted` from HTML isn't: it has the
/// app's.
pub fn message_text_box(converted: bool, cx: &App) -> Div {
    match &AppConfig::global(cx).text_font_family {
        Some(family) => div().font_family(family.clone()),
        None if converted => div(),
        None => div().font_family(monospace(cx)),
    }
}

/// The system's monospace font, or the theme's when GPUI doesn't find that.
fn monospace(cx: &App) -> SharedString {
    static SYSTEM: OnceLock<Option<SharedString>> = OnceLock::new();
    SYSTEM
        .get_or_init(|| {
            let family = crate::blitz_view::system_monospace()?;
            // A family it doesn't have gets the same font as any other such.
            let resolve = |family: &str| cx.text_system().resolve_font(&font(family.to_string()));
            (resolve(&family) != resolve("no such font")).then(|| family.into())
        })
        .clone()
        .unwrap_or_else(|| cx.theme().mono_font_family.clone())
}

/// Copy the selected text with ordinary spaces: message text keeps its columns
/// with no-break ones (`mail::message`), which break code and commands where
/// they are pasted. False if nothing is selected.
pub fn copy_selection(window: &mut Window, cx: &mut App) -> bool {
    let text = TextSelection::selected_text(window, cx).replace('\u{a0}', " ");
    // Not the first line's indent, which belongs to the text.
    let text = text.trim_end().trim_start_matches(['\r', '\n']);
    if text.trim().is_empty() {
        return false;
    }
    cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
    true
}

/// The style for message text, with clear gaps between paragraphs. A table in
/// it is a rule across the text (what an `<hr>` becomes, see `mail::message`):
/// only its top border is drawn.
pub fn message_text_style() -> TextViewStyle {
    TextViewStyle::default().paragraph_gap(rems(1.)).table(
        StyleRefinement::default()
            .h(px(1.))
            .mt(rems(0.25))
            .mb(rems(0.25))
            .border_b_0()
            .border_l_0()
            .border_r_0()
            .rounded_none()
            .overflow_hidden(),
    )
}
