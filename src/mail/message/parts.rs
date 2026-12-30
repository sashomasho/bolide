//! Which MIME parts of a message are its body, its attachments and the images
//! inside it.

use crate::mail::attachments::{AttachmentMeta, part_name};
use crate::mail::html2text;
use base64::Engine;
use mail_parser::{Message, MessagePart, PartId, PartKind};
use std::collections::HashSet;

/// Lowercased `type/subtype` MIME string for a parsed MIME part.
pub fn part_mime(part: &MessagePart<'_>) -> String {
    part.content_type()
        .map(|ct| match ct.subtype() {
            Some(sub) => format!("{}/{sub}", ct.ctype()).to_ascii_lowercase(),
            None => ct.ctype().to_ascii_lowercase(),
        })
        .unwrap_or_else(|| "application/octet-stream".to_string())
}

fn is_crypto_wrapper_mime(mime: &str) -> bool {
    matches!(
        mime,
        "application/pgp-signature"
            | "application/pkcs7-signature"
            | "application/x-pkcs7-signature"
            | "application/pgp-encrypted"
    )
}

/// The text and HTML parts among `parts`, the body as `mail-parser` lists it
/// for one view. It may have separate pieces of the kind that is not `own` to
/// the view, as when a mail program forwards an HTML message below its own
/// plain text: those stay, unless they repeat what the others say or are
/// listed as attachments.
pub(super) fn body_pieces<'a>(
    message: &'a Message<'a>,
    parts: impl Iterator<Item = MessagePart<'a>>,
    own: impl Fn(&MessagePart<'a>) -> bool,
) -> Vec<MessagePart<'a>> {
    let mut parts: Vec<_> = parts
        .filter(|p| matches!(p.kind(), PartKind::Html | PartKind::Text))
        .filter(|p| p.text().is_some_and(|text| !text.trim().is_empty()))
        .collect();
    let own_count = parts.iter().filter(|p| own(p)).count();
    if own_count == 0 || own_count == parts.len() {
        return parts;
    }
    let letters = |part: &MessagePart<'_>| -> String {
        let text = part.text().unwrap_or_default();
        let text = match part.kind() {
            PartKind::Html => html2text::convert(&text).text,
            _ => text.into_owned(),
        };
        text.chars().filter(|c| c.is_alphanumeric()).collect()
    };
    let shown: String = parts.iter().filter(|p| own(p)).map(letters).collect();
    let attached: HashSet<PartId> = attachment_parts(message).map(|p| p.id()).collect();
    parts.retain(|p| own(p) || !(attached.contains(&p.id()) || shown.contains(&letters(p))));
    parts
}

/// Every file in the message, in document order: the parts `mail-parser`
/// classifies as attachments plus inline/binary parts embedded in body lists
/// (e.g. Apple Mail inline photos), without PGP/S/MIME signature parts.
fn file_parts<'a>(msg: &'a Message<'a>) -> impl Iterator<Item = MessagePart<'a>> {
    let mut parts: Vec<MessagePart<'a>> = msg.attachments().collect();
    let mut seen: HashSet<PartId> = parts.iter().map(|p| p.id()).collect();
    for p in msg.text_body().chain(msg.html_body()) {
        if matches!(p.kind(), PartKind::InlineBinary | PartKind::Binary) && seen.insert(p.id()) {
            parts.push(p);
        }
    }
    parts.sort_by_key(|p| p.id());
    parts
        .into_iter()
        .filter(|p| !is_crypto_wrapper_mime(&part_mime(p)))
        // The ciphertext and its control part are nothing to open.
        .filter(|p| !crate::mail::crypto::inside_encrypted(p))
}

/// Whether the HTML body shows this part, by its `cid:`.
fn is_inline_cid(part: &MessagePart<'_>) -> bool {
    part.content_disposition().is_some_and(|d| d.is_inline()) && part.content_id().is_some()
}

/// The downloadable/openable parts: all files but `cid:` inline ones.
pub fn attachment_parts<'a>(msg: &'a Message<'a>) -> impl Iterator<Item = MessagePart<'a>> {
    file_parts(msg).filter(|p| !is_inline_cid(p))
}

/// The `cid:` inline images, to show with the text, which has no place for
/// them.
pub fn inline_image_parts<'a>(msg: &'a Message<'a>) -> impl Iterator<Item = MessagePart<'a>> {
    file_parts(msg).filter(|p| {
        is_inline_cid(p)
            && crate::mail::attachments::is_raster_image(
                &part_mime(p),
                p.attachment_name().unwrap_or(""),
            )
    })
}

/// Extract attachment metadata in the exact index order used by [`attachment_parts`].
pub fn extract_attachments(msg: &Message<'_>) -> Vec<AttachmentMeta> {
    attachment_parts(msg)
        .enumerate()
        .map(|(index, part)| {
            let name = part_name(&part);
            let mime = part_mime(&part);
            let size = part.decoded().len();
            AttachmentMeta {
                index,
                name,
                mime,
                size,
            }
        })
        .collect()
}

/// Replace `cid:...` references (case-insensitively, including percent-encoded `@`)
/// with `data:<mime>;base64,...` URLs so inline attachments render in both
/// `TextView` and `WebView`.
pub(super) fn inline_cid_images(message: &Message<'_>, mut html: String) -> String {
    let b64 = base64::engine::general_purpose::STANDARD;
    for part in message.parts() {
        let Some(cid) = part.content_id() else {
            continue;
        };
        let cid_clean = cid.trim().trim_matches(|c| c == '<' || c == '>');
        if cid_clean.is_empty() {
            continue;
        }
        let mime = part
            .content_type()
            .map(|ct| match ct.subtype() {
                Some(sub) => format!("{}/{sub}", ct.ctype()),
                None => ct.ctype().to_string(),
            })
            .unwrap_or_else(|| "application/octet-stream".to_string());

        let data_uri = format!("data:{mime};base64,{}", b64.encode(part.decoded().as_ref()));
        html = replace_ascii_case_insensitive(&html, &format!("cid:{cid_clean}"), &data_uri);
        if cid_clean.contains('@') {
            let encoded = cid_clean.replace('@', "%40");
            html = replace_ascii_case_insensitive(&html, &format!("cid:{encoded}"), &data_uri);
        }
    }
    html
}

fn replace_ascii_case_insensitive(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return haystack.to_string();
    }
    let lower_haystack = haystack.to_ascii_lowercase();
    let lower_needle = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(haystack.len());
    let mut last = 0;
    for (idx, _) in lower_haystack.match_indices(&lower_needle) {
        out.push_str(&haystack[last..idx]);
        out.push_str(replacement);
        last = idx + needle.len();
    }
    if last == 0 {
        return haystack.to_string();
    }
    out.push_str(&haystack[last..]);
    out
}
