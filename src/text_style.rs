//! How message text is drawn in a `TextView`.

use gpui_kit::component::text::TextViewStyle;
use gpui_kit::{StyleRefinement, Styled, px, rems};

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
