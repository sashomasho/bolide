//! How message text is drawn in a `TextView`.

use crate::config::AppConfig;
use crate::mail::message::PARAGRAPH_END;
use gpui_kit::base::TextSelection;
use gpui_kit::component::{ActiveTheme, text::TextViewStyle};
use gpui_kit::rgba;
use gpui_kit::{
    App, ClipboardItem, Div, Hsla, SharedString, StyleRefinement, Styled, Window, div, font, px,
    rems,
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

/// The selected text, as it is to be copied. None if nothing is selected.
pub fn selected_text(window: &mut Window, cx: &mut App) -> Option<String> {
    let text = as_written(&TextSelection::selected_text(window, cx));
    (!text.trim().is_empty()).then_some(text)
}

/// Copy the selected text. False if nothing is selected.
pub fn copy_selection(window: &mut Window, cx: &mut App) -> bool {
    let Some(text) = selected_text(window, cx) else {
        return false;
    };
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    true
}

/// Selected message text without what is only there to show it
/// (`mail::message`): the no-break spaces that keep its columns, which break
/// code and commands where they are pasted, and the marks at the ends of
/// paragraphs, which become blank lines.
fn as_written(selected: &str) -> String {
    let text = selected
        .replace(&format!("{PARAGRAPH_END}\n"), "\n\n")
        .replace('\u{a0}', " ");
    text.trim_end_matches(|c: char| c.is_whitespace() || c == PARAGRAPH_END)
        // Not the first line's indent, which belongs to the text.
        .trim_start_matches(['\r', '\n', PARAGRAPH_END])
        .to_string()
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

/// The backgrounds of the find matches and of the current one. The text over
/// them keeps its color, so they are dark where that is light.
pub fn match_backgrounds(cx: &App) -> (Hsla, Hsla) {
    let (other, current) = if cx.theme().foreground.l > 0.5 {
        (0x5c5000ff, 0x8a3d00ff)
    } else {
        (0xffe066ff, 0xff9632ff)
    };
    (rgba(other).into(), rgba(current).into())
}

#[cfg(test)]
mod tests {
    use super::as_written;

    #[::core::prelude::v1::test]
    fn copied_text_has_nothing_invisible() {
        assert_eq!(
            as_written("\n  a\u{a0}\u{a0} b\nc\u{200b}\nd\u{200b}\n"),
            "  a   b\nc\n\nd"
        );
        assert_eq!(as_written("whole paragraph\u{200b}"), "whole paragraph");
        assert_eq!(as_written("\u{200b}\n"), "");
    }
}
