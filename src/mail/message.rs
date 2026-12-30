use crate::mail::attachments::AttachmentMeta;
use crate::mail::calendar::{self, CalendarEvent};
use crate::mail::html2text;
use crate::mail::notmuch_db::{DbRevision, ThreadDetail, ThreadMessageMeta};
use anyhow::{Context, Result, bail};
use mail_parser::{AddressList, HeaderForm, Message, MessageParser, MessagePart, PartKind};
use std::borrow::Cow;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

mod markdown;
mod parts;
mod rich_text;
mod sample;
mod text_links;

pub use markdown::PARAGRAPH_END;
pub use parts::{attachment_parts, extract_attachments, inline_image_parts, part_mime};
use parts::{body_pieces, inline_cid_images};
pub(crate) use rich_text::plain_text_to_rich_html;
pub use rich_text::{FOLD_SCHEME, RichBody, TextSource};
use rich_text::{converted_lines, is_forward, plain_text_lines};
pub use sample::sample_email;

#[derive(Clone, Debug)]
pub struct ParsedEmail {
    pub source_label: String,
    pub subject: String,
    pub from: String,
    pub to: String,
    pub cc: String,
    pub date: String,
    /// Every RFC 5322 header field of the message in original order.
    pub headers: Vec<HeaderField>,
    /// Genuine `text/html` body (with `cid:` attachments inlined), rendered by Blitz.
    pub html: Option<String>,
    /// Genuine `text/plain` body with its paragraphs, quotes and links, rendered
    /// natively by GPUI `TextView`.
    pub rich_text: Option<RichBody>,
    /// The text was converted from the HTML: the message has no text part.
    pub text_converted: bool,
    /// Plain-text body (from `text/plain` or converted from HTML via `html2text`),
    /// used for in-thread find and highlighted plain-text rendering.
    pub plain_text: String,
    /// Downloadable/openable MIME attachments (excluding `cid:` inline images and signatures).
    pub attachments: Vec<AttachmentMeta>,
    /// Has inline images to show with the text (`inline_image_parts`).
    pub inline_images: bool,
    /// Calendar invites among the parts (`calendar.rs`), shown as event cards.
    pub events: Vec<CalendarEvent>,
    /// Has a `multipart/signed` part (verified separately, `crypto.rs`).
    pub signed: bool,
    /// Has an encrypted part not decrypted yet.
    pub encrypted: bool,
    /// Only part of the message is (or was) encrypted: the rest came in the
    /// clear and may not be from the sender of the encrypted part.
    pub partly_encrypted: bool,
    /// Read from its decrypted version (`crypto::decrypt_message`).
    pub decrypted: bool,
}

/// Load an email from either a single Maildir message file or a Maildir folder.
///
/// When given a directory, this checks `new/` and `cur/` (standard Maildir layout)
/// or the directory itself, and picks the most recently modified message that
/// contains an HTML body (falling back to the newest parseable message).
pub fn load_email(path: &Path) -> Result<ParsedEmail> {
    if path.is_file() {
        let raw = crate::mail::crypto::read_unsplit(path)
            .with_context(|| format!("failed to read email file: {}", path.display()))?;
        let rebuilt = crate::mail::uuencode::to_attachments(&raw);
        let shown = rebuilt.as_deref().unwrap_or(&raw);
        let mut email = parse_rfc822(shown, path.display().to_string())?;
        // Show the header as it came, not as rebuilt.
        if rebuilt.is_some()
            && let Some(original) = parse_headers(&raw)
        {
            email.headers = extract_headers(&original);
        }
        if let Some(d) = crate::mail::crypto::decrypted(path) {
            email.decrypted = true;
            email.partly_encrypted = d.partial;
        }
        return Ok(email);
    }

    if path.is_dir() {
        let candidates = collect_maildir_files(path)?;
        if candidates.is_empty() {
            bail!("no email files found in {}", path.display());
        }

        let mut fallback: Option<ParsedEmail> = None;
        for file in candidates {
            let Ok(raw) = fs::read(&file) else {
                continue;
            };
            let Ok(parsed) = parse_rfc822(&raw, file.display().to_string()) else {
                continue;
            };
            if parsed.html.is_some() {
                return Ok(parsed);
            }
            if fallback.is_none() {
                fallback = Some(parsed);
            }
        }

        return fallback
            .with_context(|| format!("no parseable email messages found in {}", path.display()));
    }

    bail!("path does not exist: {}", path.display());
}

fn collect_maildir_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let new_dir = dir.join("new");
    let cur_dir = dir.join("cur");

    let search_dirs: Vec<PathBuf> = if new_dir.is_dir() || cur_dir.is_dir() {
        [new_dir, cur_dir]
            .into_iter()
            .filter(|d| d.is_dir())
            .collect()
    } else {
        vec![dir.to_path_buf()]
    };

    let mut entries: Vec<(SystemTime, PathBuf)> = Vec::new();
    for search_dir in search_dirs {
        for entry in fs::read_dir(&search_dir)
            .with_context(|| format!("failed to read directory: {}", search_dir.display()))?
        {
            let entry = entry?;
            let path = entry.path();
            let file_name = entry.file_name();
            let name = file_name.to_string_lossy();
            // Skip hidden Maildir metadata files (e.g. .uidvalidity, dovecot-*)
            if name.starts_with('.') {
                continue;
            }
            let meta = match entry.metadata() {
                Ok(m) if m.is_file() => m,
                _ => continue,
            };
            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            entries.push((mtime, path));
        }
    }

    // Newest messages first.
    entries.sort_by_key(|a| std::cmp::Reverse(a.0));
    Ok(entries.into_iter().map(|(_, p)| p).collect())
}

/// `raw` parsed, `None` also when the parser panics on it: mail is untrusted
/// input, and a panic would bring down the app (on the UI thread directly; in
/// a background task once its result is awaited).
pub fn parse_message(raw: &[u8]) -> Option<Message<'_>> {
    std::panic::catch_unwind(|| MessageParser::default().parse(raw))
        .ok()
        .flatten()
}

/// The headers of `raw` parsed, `None` also when the parser panics.
pub fn parse_headers(raw: &[u8]) -> Option<Message<'_>> {
    std::panic::catch_unwind(|| MessageParser::default().parse_headers(raw))
        .ok()
        .flatten()
}

/// The message ready to show; an error also when a parser or converter
/// panics on it (see `parse_message`), shown in place of the message.
pub fn parse_rfc822(raw: &[u8], source_label: String) -> Result<ParsedEmail> {
    std::panic::catch_unwind(|| parse_rfc822_unguarded(raw, source_label)).unwrap_or_else(|_| {
        bail!("this message could not be read: the parser failed on it (a bug worth reporting)")
    })
}

pub(crate) fn parse_rfc822_unguarded(raw: &[u8], source_label: String) -> Result<ParsedEmail> {
    let message = parse_message(raw).context("failed to parse RFC 5322 / MIME email")?;

    let subject = message
        .subject()
        .unwrap_or("(No subject)")
        .trim()
        .to_string();
    let from = format_address(message.from()).unwrap_or_else(|| "(Unknown sender)".into());
    let to = format_address(message.to()).unwrap_or_else(|| "(No recipients)".into());
    let cc = format_address(message.cc()).unwrap_or_default();
    let date = message
        .date()
        .map(|d| d.to_rfc3339())
        .unwrap_or_else(|| "(Unknown date)".into());
    let headers = extract_headers(&message);

    // Inspect actual MIME part kinds instead of `message.body_html(0)`:
    // `mail-parser 1.0` includes `PartKind::Text` stand-ins in `html_body()`
    // and auto-converts them with `text_to_html`, which would falsely mark
    // plain-text-only emails as HTML.
    let is_html = |part: &MessagePart<'_>| matches!(part.kind(), PartKind::Html);
    let html_parts = body_pieces(&message, message.html_body(), is_html);
    let mut text_parts = body_pieces(&message, message.text_body(), |part| !is_html(part));
    // No text of its own, or a blank one: converted from the HTML.
    if text_parts.iter().all(is_html) {
        text_parts.clone_from(&html_parts);
    }

    let html = html_parts.iter().any(is_html).then(|| {
        let pieces: Vec<Cow<'_, str>> = html_parts
            .iter()
            .filter_map(|part| {
                let text = part.text()?;
                Some(if is_html(part) {
                    text
                } else {
                    format!("<div>{}</div>", plain_text_to_rich_html(&text)).into()
                })
            })
            .collect();
        inline_cid_images(&message, pieces.join("\n"))
    });

    let text_converted = !text_parts.is_empty() && text_parts.iter().all(is_html);
    let (rich_text, plain_text) = if text_parts.is_empty() {
        (None, String::new())
    } else if !text_parts.iter().any(is_html) {
        let texts: Vec<_> = text_parts.iter().filter_map(|part| part.text()).collect();
        let joined = texts.join("\n\n");
        (Some(RichBody::from_plain(&joined)), joined)
    } else {
        // HTML is converted to clean plain text with preserved links, so
        // `TextView` / `H` always has a readable plain view.
        let mut lines = Vec::new();
        let mut plain = String::new();
        for part in &text_parts {
            let Some(text) = part.text() else {
                continue;
            };
            let conv = is_html(part).then(|| html2text::convert(&text));
            let shown = conv.as_ref().map_or(text.as_ref(), |conv| &conv.text);
            if shown.is_empty() {
                continue;
            }
            if !plain.is_empty() {
                plain.push_str("\n\n");
            }
            let base = plain.len();
            let mut piece = match &conv {
                Some(conv) => converted_lines(conv, base),
                None => plain_text_lines(shown),
            };
            if conv.is_none() {
                for line in &mut piece {
                    line.at += base;
                }
            }
            if let Some(first) = piece.first_mut() {
                first.after_gap = true;
            }
            lines.extend(piece);
            plain.push_str(shown);
        }
        let rich = (!lines.is_empty()).then(|| RichBody::new(lines));
        (rich, plain)
    };

    // A forwarded message is what the mail is about: only fold history in others.
    let rich_text = if is_forward(&subject) {
        rich_text
    } else {
        rich_text.map(RichBody::fold_history)
    };

    let attachments = extract_attachments(&message);
    let events = calendar::events_of(&message);

    Ok(ParsedEmail {
        source_label,
        subject,
        from,
        to,
        cc,
        date,
        headers,
        html,
        rich_text,
        text_converted,
        plain_text,
        attachments,
        inline_images: inline_image_parts(&message).next().is_some(),
        events,
        signed: crate::mail::crypto::has_signature(&message),
        encrypted: crate::mail::crypto::is_encrypted(&message),
        partly_encrypted: crate::mail::crypto::has_clear_parts(&message),
        decrypted: false,
    })
}

/// One header field of a message.
#[derive(Clone, Debug, PartialEq)]
pub struct HeaderField {
    /// The name as written in the message.
    pub name: String,
    /// RFC 2047-decoded and unfolded, for display.
    pub value: String,
    /// The value as written (folding kept, `\n` line breaks), for copying.
    pub raw: String,
}

/// Extract every header field in original order, keeping the raw value next to a
/// decoded (RFC 2047) and unfolded one.
pub fn extract_headers(msg: &Message<'_>) -> Vec<HeaderField> {
    msg.headers()
        .iter()
        .map(|h| {
            let raw_bytes = String::from_utf8_lossy(h.raw_value());
            let raw = raw_bytes
                .trim_start_matches([' ', '\t'])
                .trim_end()
                .replace("\r\n", "\n");
            let parsed = h.parse_as(HeaderForm::Text);
            let value = match parsed.value().as_text() {
                Some(t) => t.to_string(),
                None => raw.split_whitespace().collect::<Vec<_>>().join(" "),
            };
            HeaderField {
                name: h.raw_name().to_string(),
                value,
                raw,
            }
        })
        .collect()
}

fn format_address(addr: Option<AddressList<'_>>) -> Option<String> {
    let addr = addr?;
    let formatted: Vec<String> = addr
        .mailboxes()
        .filter_map(|a| match (a.name(), a.address()) {
            (Some(name), Some(email)) => Some(format!("{name} <{email}>")),
            (None, Some(email)) => Some(email.to_string()),
            (Some(name), None) => Some(name.to_string()),
            (None, None) => None,
        })
        .collect();

    if formatted.is_empty() {
        None
    } else {
        Some(formatted.join(", "))
    }
}

/// The one-message "thread" of an email that came attached to another, from
/// its file. Its id is made up: the `Message-ID` it claims may be that of a
/// message in the mailbox, which must not be taken for this one.
pub fn attached_thread(path: &Path) -> Result<ThreadDetail> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let raw = fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    let msg = parse_headers(&raw).context("failed to parse RFC 5322 / MIME email")?;
    // Spaces: never the id of a message notmuch knows.
    let id = format!("attached email {}", NEXT.fetch_add(1, Ordering::Relaxed));
    let subject = msg.subject().unwrap_or("(No subject)").trim().to_string();
    let meta = ThreadMessageMeta {
        id: id.clone(),
        path: path.to_path_buf(),
        depth: 0,
        from: format_address(msg.from()).unwrap_or_else(|| "(Unknown sender)".into()),
        to: format_address(msg.to()).unwrap_or_default(),
        cc: format_address(msg.cc()).unwrap_or_default(),
        date: msg.date().map_or(0, |d| d.to_timestamp()),
        subject: subject.clone(),
        tags: Vec::new(),
        unread: false,
    };
    Ok(ThreadDetail {
        thread_id: id,
        subject,
        messages: vec![meta],
        revision: DbRevision {
            uuid: String::new(),
            revision: 0,
        },
    })
}

#[cfg(test)]
mod tests;
