//! Attachment filenames as shown in the UI.

use crate::mail::attachments::split_name_ext;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

/// Render an attachment filename whose stem truncates with `…` while the file
/// extension stays intact and unclipped.
pub fn render_attachment_name(name: &str) -> Div {
    let (stem, ext) = split_name_ext(name);
    div()
        .min_w_0()
        .flex()
        .flex_row()
        .items_center()
        .overflow_hidden()
        .child(div().min_w_0().truncate().child(stem.to_string()))
        .when(!ext.is_empty(), |el| {
            el.child(
                div()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .child(ext.to_string()),
            )
        })
}
