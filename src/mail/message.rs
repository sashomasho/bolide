use crate::mail::attachments::{AttachmentMeta, part_name};
use crate::mail::calendar::{self, CalendarEvent};
use crate::mail::html2text::{self, Converted, Piece};
use crate::mail::notmuch_db::{DbRevision, ThreadDetail, ThreadMessageMeta};
use anyhow::{Context, Result, bail};
use base64::Engine;
use mail_parser::{AddressList, HeaderForm, Message, MessageParser, MessagePart, PartId, PartKind};
use std::borrow::Cow;
use std::collections::HashSet;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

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
    /// Genuine `text/plain` body formatted as semantic HTML (`<p>`, `<br>`,
    /// `<blockquote>`, auto-linked `<a>`), rendered natively by GPUI `TextView`.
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
        let raw = crate::mail::crypto::read_message(path)
            .with_context(|| format!("failed to read email file: {}", path.display()))?;
        let mut email = parse_rfc822(&raw, path.display().to_string())?;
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
fn body_pieces<'a>(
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
#[allow(dead_code, reason = "used once attached emails open in a tab")]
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

/// Replace `cid:...` references (case-insensitively, including percent-encoded `@`)
/// with `data:<mime>;base64,...` URLs so inline attachments render in both
/// `TextView` and `WebView`.
fn inline_cid_images(message: &Message<'_>, mut html: String) -> String {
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

fn escape_html(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// A plain-text body, formatted line by line, and its long quotes, which can
/// be folded.
#[derive(Clone, Debug, Default)]
pub struct RichBody {
    lines: Vec<RichLine>,
    folds: Vec<Fold>,
}

#[derive(Clone, Debug)]
struct RichLine {
    /// Where the line starts in the message's plain text.
    at: usize,
    /// Blank lines come before it.
    after_gap: bool,
    /// Quote level.
    level: usize,
    /// About how many rows it takes.
    rows: usize,
    /// The header field it starts with, if it may be of a quoted header.
    field: Option<Field>,
    /// `None`: a rule across the text.
    html: Option<String>,
}

/// A field of the header Outlook puts above the message replied to.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Field {
    From,
    Sent,
    Other,
}

impl Field {
    /// The field `line` starts with, in English or Bulgarian: `From: Ann`,
    /// `*Изпратено:* ...`.
    fn of(line: &str) -> Option<Self> {
        let (label, _) = line.split_once(':')?;
        let label = label.trim_matches(|c: char| c.is_whitespace() || matches!(c, '*' | '_'));
        match label.to_lowercase().as_str() {
            "from" | "от" => Some(Self::From),
            "sent" | "date" | "изпратено" | "дата" => Some(Self::Sent),
            "to" | "cc" | "subject" | "до" | "копие" | "як" | "тема" | "относно" => {
                Some(Self::Other)
            }
            _ => None,
        }
    }
}

/// Whether a subject is that of a forwarded message.
fn is_forward(subject: &str) -> bool {
    let subject = subject.trim_start().to_lowercase();
    ["fw:", "fwd:", "препр:", "пр:"]
        .iter()
        .any(|prefix| subject.starts_with(prefix))
}

/// The part of a long quote, or of the conversation below a reply, hidden
/// while it is folded.
#[derive(Clone, Debug)]
struct Fold {
    /// Quote level of its link.
    level: usize,
    lines: Range<usize>,
    /// The same in the message's plain text.
    text: Range<usize>,
}

/// Quotes longer than this many rows can be folded...
const LONG_QUOTE_ROWS: usize = 20;
/// ...to about this many.
const FOLDED_ROWS: usize = 5;
/// About how many characters fit on a row.
const ROW_CHARS: usize = 100;

/// The target of the link that folds or unfolds a quote, before its number.
/// Links in mail only get http(s) and `mailto:` targets.
pub const FOLD_SCHEME: &str = "bolide-quote:";

impl RichBody {
    pub fn from_plain(text: &str) -> Self {
        Self::new(plain_text_lines(text))
    }

    fn new(lines: Vec<RichLine>) -> Self {
        let mut folds = Vec::new();
        // A message that is all quote stays open.
        if lines.iter().any(|l| l.level == 0) {
            let mut start = 0;
            for quote in lines.chunk_by(|a, b| (a.level > 0) == (b.level > 0)) {
                let end = start + quote.len();
                let rows: usize = quote.iter().map(|l| l.rows).sum();
                if quote[0].level > 0 && rows > LONG_QUOTE_ROWS {
                    let mut shown = 0;
                    let first_hidden = quote.iter().position(|l| {
                        let hide = shown >= FOLDED_ROWS;
                        shown += l.rows;
                        hide
                    });
                    if let Some(first) = first_hidden.map(|ix| start + ix) {
                        let text_end = lines.get(end).map_or(usize::MAX, |l| l.at);
                        folds.push(Fold {
                            level: 1,
                            lines: first..end,
                            text: lines[first].at..text_end,
                        });
                    }
                }
                start = end;
            }
        }
        Self { lines, folds }
    }

    /// Also fold the earlier conversation that Outlook leaves unquoted below
    /// a reply, under the header of the message replied to.
    fn fold_history(mut self) -> Self {
        // Its header has these fields within a few lines (a long `To` wraps).
        const HEADER_LINES: usize = 8;
        let is_header = |ix: usize| {
            let header = &self.lines[ix..self.lines.len().min(ix + HEADER_LINES)];
            let has = |field| {
                header
                    .iter()
                    .any(|l| l.level == 0 && l.field == Some(field))
            };
            header[0].level == 0
                && header[0].field == Some(Field::From)
                && has(Field::Sent)
                && has(Field::Other)
        };
        let Some(start) = (0..self.lines.len()).find(|&ix| is_header(ix)) else {
            return self;
        };
        // What is above: the reply, then maybe a rule or a line such as
        // `-----Original Message-----`.
        let is_separator = |l: &RichLine| {
            l.html
                .as_ref()
                .is_none_or(|html| html.starts_with("--") || html.starts_with("__"))
        };
        let above = &self.lines[..start];
        let forwarded = above.last().and_then(|l| l.html.as_ref()).is_some_and(|l| {
            let line = l.to_lowercase();
            line.starts_with("--") && (line.contains("forward") || line.contains("препрат"))
        });
        if forwarded || above.iter().all(is_separator) {
            return self;
        }
        let rest = &self.lines[start..];
        let header_len = rest
            .iter()
            .take(HEADER_LINES)
            .rposition(|l| l.level == 0 && l.field.is_some())
            .map_or(0, |last| last + 1);
        let hidden = start + header_len..self.lines.len();
        if hidden.is_empty() || rest.iter().map(|l| l.rows).sum::<usize>() <= LONG_QUOTE_ROWS {
            return self;
        }
        // Quotes below are hidden with the rest.
        self.folds.retain(|f| f.lines.end <= start);
        self.folds.push(Fold {
            level: 0,
            text: self.lines[hidden.start].at..usize::MAX,
            lines: hidden,
        });
        self
    }

    /// How many quotes can be folded.
    pub fn folds(&self) -> usize {
        self.folds.len()
    }

    /// The fold that hides byte `at` of the message's plain text.
    pub fn fold_at(&self, at: usize) -> Option<usize> {
        self.folds.iter().position(|f| f.text.contains(&at))
    }

    /// Semantic HTML for `TextView`, all of it.
    pub fn html(&self) -> String {
        self.build(None)
    }

    /// The same with the long quotes folded, except the ones in `open`. Each
    /// has a link that folds or unfolds it.
    pub fn folded_html(&self, open: &HashSet<usize>) -> String {
        self.build(Some(open))
    }

    fn build(&self, open: Option<&HashSet<usize>>) -> String {
        if self.lines.is_empty() {
            return "<p><em>(Empty email body)</em></p>".to_string();
        }
        let mut rich = RichText::default();
        let mut folds = self
            .folds
            .iter()
            .enumerate()
            .filter(|_| open.is_some())
            .peekable();
        let mut ix = 0;
        while let Some(line) = self.lines.get(ix) {
            if let Some((n, fold)) = folds.next_if(|(_, f)| f.lines.start == ix) {
                let is_open = open.is_some_and(|open| open.contains(&n));
                rich.blank_line();
                rich.start_line(fold.level);
                rich.out.push_str(&format!(
                    "<a href=\"{FOLD_SCHEME}{n}\"><i>{} {} {}</i></a>",
                    if is_open { "▾ Hide" } else { "▸ Show" },
                    fold.lines.len(),
                    match (fold.lines.len(), is_open) {
                        (1, true) => "line",
                        (1, false) => "more line",
                        (_, true) => "lines",
                        (_, false) => "more lines",
                    },
                ));
                rich.blank_line();
                if !is_open {
                    ix = fold.lines.end;
                    continue;
                }
            }
            if line.after_gap {
                rich.blank_line();
            }
            match &line.html {
                Some(html) => {
                    rich.start_line(line.level);
                    rich.out.push_str(html);
                }
                None => rich.rule(line.level),
            }
            ix += 1;
        }
        rich.finish()
    }
}

/// Builds the HTML of a plain-text body for `TextView`, line by line:
/// paragraphs, and reply quotes as a `<blockquote>` per level.
///
/// Blank lines, and quote lines with nothing but `>`, only separate
/// paragraphs, however many there are, and don't end a quote.
#[derive(Default)]
struct RichText {
    out: String,
    /// How many `<blockquote>`s are open.
    level: usize,
    /// Whether a `<p>` is open.
    paragraph: bool,
    gap: bool,
}

/// Deeper quotes are shown at this level: each one narrows the text.
const MAX_QUOTE_LEVEL: usize = 8;

impl RichText {
    fn is_blank(line: &str) -> bool {
        line.chars().all(|c| c == '>' || c.is_whitespace())
    }

    fn blank_line(&mut self) {
        self.gap = true;
    }

    /// A line's quote level and what follows its `>`s (`>> a`, `> > a`).
    fn split_quote(line: &str) -> (usize, &str) {
        let (mut level, mut rest) = (0, line);
        while let Some(quoted) = rest.strip_prefix('>') {
            level += 1;
            rest = quoted.strip_prefix(' ').unwrap_or(quoted);
        }
        (level.min(MAX_QUOTE_LEVEL), rest)
    }

    /// Start a line; its content then goes to `out`.
    fn start_line(&mut self, level: usize) {
        if self.paragraph && self.level == level {
            self.out
                .push_str(if self.gap { PARAGRAPH_BREAK } else { "<br>" });
        } else {
            self.go_to_level(level);
            // The lines go in a `<p>` in quotes too: straight in the
            // `<blockquote>`, each line and each `<br>` becomes a block.
            self.out.push_str("<p>");
            self.paragraph = true;
        }
        self.gap = false;
    }

    /// A line across the text. `TextView` draws nothing for an `<hr>`, so it
    /// is a table, which nothing else here is, and the view styles it as a line.
    fn rule(&mut self, level: usize) {
        self.go_to_level(level);
        self.out.push_str("<table><tr><td>");
        self.out.push_str(html2text::RULE);
        self.out.push_str("</td></tr></table>");
        self.gap = false;
    }

    /// End the open paragraph, then open or close quotes up to `level`,
    /// leaving the ones around both open.
    fn go_to_level(&mut self, level: usize) {
        if std::mem::take(&mut self.paragraph) {
            self.out.push_str("</p>");
        }
        for _ in level..self.level {
            self.out.push_str("</blockquote>");
        }
        for _ in self.level..level {
            self.out.push_str("<blockquote>");
        }
        self.level = level;
    }

    fn finish(mut self) -> String {
        self.go_to_level(0);
        group_paragraphs(self.out)
    }
}

/// `RichText` escapes the message's own `<`, so this is always its own.
const PARAGRAPH_BREAK: &str = "</p><p>";

/// Above this many paragraph breaks, `group_paragraphs` joins paragraphs.
const MANY_PARAGRAPHS: usize = 500;
/// How many paragraphs it puts in one block.
const PARAGRAPHS_PER_BLOCK: usize = 10;

/// Join the paragraphs of a very long text into larger blocks, a blank line
/// between them. `TextView` lays out every block on each frame, on screen or
/// not, so a thousand short paragraphs take most of a 120 Hz frame.
fn group_paragraphs(html: String) -> String {
    if html.matches(PARAGRAPH_BREAK).count() <= MANY_PARAGRAPHS {
        return html;
    }
    let mut out = String::with_capacity(html.len());
    for (ix, paragraph) in html.split(PARAGRAPH_BREAK).enumerate() {
        if ix > 0 {
            out.push_str(if ix % PARAGRAPHS_PER_BLOCK == 0 {
                PARAGRAPH_BREAK
            } else {
                "<br><br>"
            });
        }
        out.push_str(paragraph);
    }
    out
}

/// Format a plain-text email into clean semantic HTML for native GPUI `TextView`:
/// preserves line breaks, renders `>` reply quotes as `<blockquote>`, and
/// auto-links web and email addresses.
pub(crate) fn plain_text_to_rich_html(text: &str) -> String {
    RichBody::from_plain(text).html()
}

fn plain_text_lines(text: &str) -> Vec<RichLine> {
    struct Line<'a> {
        at: usize,
        after_gap: bool,
        level: usize,
        content: Cow<'a, str>,
    }

    let mut lines: Vec<Line<'_>> = Vec::new();
    let mut after_gap = false;
    let mut next = 0;
    for line in text.split_inclusive('\n') {
        let at = next;
        next += line.len();
        if RichText::is_blank(line) {
            after_gap = true;
            continue;
        }
        let (level, content) = RichText::split_quote(line.trim_end_matches(['\r', '\n']));
        match lines.last_mut() {
            Some(last) if continues_address(&last.content, content) => {
                let joined = format!("{}{}", last.content.trim_end(), content.trim_start());
                last.content = joined.into();
            }
            Some(last)
                if last.level == level && !after_gap && continues_link(&last.content, content) =>
            {
                let joined = format!("{} {}", last.content.trim_end(), content.trim_start());
                last.content = joined.into();
            }
            _ => lines.push(Line {
                at,
                after_gap,
                level,
                content: content.into(),
            }),
        }
        after_gap = false;
    }

    lines
        .into_iter()
        .map(|line| {
            let mut html = String::new();
            linkify_and_escape(&line.content, &mut html);
            RichLine {
                at: line.at,
                after_gap: line.after_gap,
                level: line.level,
                rows: line.content.chars().count() / ROW_CHARS + 1,
                field: Field::of(&line.content),
                html: Some(html),
            }
        })
        .collect()
}

/// The lines of an `html2text::Converted` document, with `<b>`, `<i>`,
/// clickable `<a>` and rules, keeping link targets visible
/// (`text [short-target]`) just like `notmuch-tauri`. Its text starts at
/// `base` in the message's plain text.
fn converted_lines(converted: &Converted, base: usize) -> Vec<RichLine> {
    // First split the piece stream into logical lines, preserving links inline.
    let mut lines: Vec<Vec<Piece<'_>>> = vec![Vec::new()];
    for piece in converted.pieces() {
        if piece.href.is_some() {
            lines.last_mut().unwrap().push(piece);
            continue;
        }
        let mut start = piece.start;
        for (ix, text) in piece.text.split('\n').enumerate() {
            if ix > 0 {
                lines.push(Vec::new());
            }
            if !text.is_empty() {
                let href = None;
                lines.last_mut().unwrap().push(Piece { start, text, href });
            }
            start += text.len() + 1;
        }
    }

    let mut rich = Vec::new();
    let mut after_gap = false;
    for mut line in lines {
        let is_blank = line.iter().all(|piece| match piece.href {
            None => RichText::is_blank(piece.text),
            Some(_) => piece.text.trim().is_empty(),
        });
        if is_blank {
            after_gap = true;
            continue;
        }

        let at = base + line[0].start;
        let after_gap = std::mem::take(&mut after_gap);
        let mut level = 0;
        if let Some(first) = line.first_mut().filter(|first| first.href.is_none()) {
            let (quotes, rest) = RichText::split_quote(first.text);
            level = quotes;
            first.start += first.text.len() - rest.len();
            first.text = rest;
        }
        if matches!(
            line[..],
            [Piece {
                text: html2text::RULE,
                ..
            }]
        ) {
            rich.push(RichLine {
                at,
                after_gap,
                level,
                rows: 1,
                field: None,
                html: None,
            });
            continue;
        }

        let chars: usize = line.iter().map(|p| p.text.chars().count()).sum();
        let field = line.first().and_then(|p| Field::of(p.text));
        let mut html = String::new();
        let out = &mut html;
        for piece in line {
            let runs = converted.runs(piece.start..piece.start + piece.text.len());
            let Some(href) = piece.href else {
                push_runs(runs, linkify_and_escape, out);
                continue;
            };
            let escape = |text: &str, out: &mut String| out.push_str(&escape_html(text));
            if html2text::shows_target(piece.text, href) {
                out.push_str("<a href=\"");
                out.push_str(&escape_html(href));
                out.push_str("\">");
                push_runs(runs, escape, out);
                out.push_str("</a>");
            } else {
                push_runs(runs, escape, out);
                out.push_str(" <a href=\"");
                out.push_str(&escape_html(href));
                out.push_str("\">[");
                out.push_str(&escape_html(&html2text::short_target(href)));
                out.push_str("]</a>");
            }
        }
        rich.push(RichLine {
            at,
            after_gap,
            level,
            rows: chars / ROW_CHARS + 1,
            field,
            html: Some(html),
        });
    }
    rich
}

/// Append `(text, bold, italic)` runs, each written by `push`.
fn push_runs<'a>(
    runs: impl Iterator<Item = (&'a str, bool, bool)>,
    push: impl Fn(&str, &mut String),
    out: &mut String,
) {
    for (text, bold, italic) in runs {
        let tags = [(bold, "<b>", "</b>"), (italic, "<i>", "</i>")];
        for (_, open, _) in tags.iter().filter(|(on, ..)| *on) {
            out.push_str(open);
        }
        push(text, out);
        for (_, _, close) in tags.iter().rev().filter(|(on, ..)| *on) {
            out.push_str(close);
        }
    }
}

/// Append `line`, escaped, with its web and email addresses as links.
fn linkify_and_escape(line: &str, out: &mut String) {
    let mut rest = line;
    loop {
        let link = match (find_url(rest), find_email(rest)) {
            (Some(url), Some(email)) if email.range.start < url.range.start => email,
            (Some(url), _) => url,
            (None, Some(email)) => email,
            (None, None) => break,
        };
        out.push_str(&escape_html(&rest[..link.range.start]));
        out.push_str("<a href=\"");
        out.push_str(&escape_html(&link.href));
        out.push_str("\">");
        out.push_str(&escape_html(link.text));
        out.push_str("</a>");
        rest = &rest[link.range.end..];
    }
    out.push_str(&escape_html(rest));
}

/// A link found in plain text: what it replaces, shows and opens.
struct TextLink<'a> {
    range: std::ops::Range<usize>,
    text: &'a str,
    href: String,
}

/// Length of the link target `s` starts with, without trailing punctuation.
fn target_len(s: &str) -> usize {
    let end = s
        .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\''))
        .unwrap_or(s.len());
    s[..end]
        .trim_end_matches(['.', ',', ';', ':', ')', ']', '!', '?'])
        .len()
}

/// The first `http://` or `https://` URL in `s`, with the copy of itself or
/// the bare name (`x.bg<https://x.bg>`) that HTML turned into text often has.
fn find_url(s: &str) -> Option<TextLink<'_>> {
    let start = match (s.find("https://"), s.find("http://")) {
        (Some(a), Some(b)) => a.min(b),
        (a, b) => a.or(b)?,
    };
    let range = start..start + target_len(&s[start..]);
    let url = &s[range.clone()];
    let mut link = TextLink {
        range,
        text: url,
        href: url.to_string(),
    };
    if let Some(name) = s[..start].trim_end().strip_suffix(['<', '(', '['])
        && let Some((target, len)) = bracketed_url(&s[name.len()..])
        && same_link(last_word(name), target)
    {
        let end = name.trim_end().len();
        link.text = last_word(name);
        link.range = end - link.text.len()..name.len() + len;
    } else if let Some((target, len)) = bracketed_url(&s[link.range.end..])
        && same_link(url, target)
    {
        link.range.end += len;
    }
    Some(link)
}

/// The URL in brackets `s` starts with, and the length up to the closing one.
fn bracketed_url(s: &str) -> Option<(&str, usize)> {
    let open = s.trim_start();
    let close = match open.chars().next()? {
        '<' => '>',
        '(' => ')',
        '[' => ']',
        _ => return None,
    };
    let url = open[1..].trim_start();
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return None;
    }
    let (url, rest) = url.split_at(target_len(url));
    let rest = rest.trim_start().strip_prefix(close)?;
    Some((url, s.len() - rest.len()))
}

/// The end of `s` that could be a link's text, up to a space or bracket.
fn last_word(s: &str) -> &str {
    s.trim_end()
        .rsplit(|c: char| c.is_whitespace() || "<>()[]\"'".contains(c))
        .next()
        .unwrap_or_default()
}

/// Whether `text` says all there is to know about the link to `url`: it may
/// lack the scheme or a final `/`, and the host's case doesn't matter.
fn same_link(text: &str, url: &str) -> bool {
    let Some((scheme, target)) = url.split_once("://") else {
        return false;
    };
    let text = match text.split_once("://") {
        Some((s, text)) if s == scheme => text,
        _ => text,
    };
    let split = |s: &'_ str| s.find(['/', '?', '#']).unwrap_or(s.len());
    let trim = |s| str::strip_suffix(s, '/').unwrap_or(s);
    let (text, target) = (trim(text), trim(target));
    let (host, path) = text.split_at(split(text));
    let (target_host, target_path) = target.split_at(split(target));
    !host.is_empty() && host.eq_ignore_ascii_case(target_host) && path == target_path
}

/// Whether `next` starts with the copy of the link `line` ends with.
fn continues_link(line: &str, next: &str) -> bool {
    bracketed_url(next).is_some_and(|(url, _)| same_link(last_word(line), url))
}

const MAILTO: &str = "mailto:";

/// The first email address in `s`, with the `mailto:` before it and the
/// parameters after that, or the copies of itself some clients add.
fn find_email(s: &str) -> Option<TextLink<'_>> {
    let address = s.match_indices('@').find_map(|(at, _)| address_at(s, at))?;
    let text = &s[address.clone()];
    let scheme = address.start.checked_sub(MAILTO.len()).filter(|&start| {
        s.get(start..address.start)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case(MAILTO))
    });
    if let Some(start) = scheme {
        let mut end = address.end;
        if s[end..].starts_with('?') {
            end += target_len(&s[end..]);
        }
        return Some(TextLink {
            range: start..end,
            text: &s[start..end],
            href: format!("{MAILTO}{}", &s[address.start..end]),
        });
    }
    let end = address.end + repeated_address_len(&s[address.end..], text);
    Some(TextLink {
        range: address.start..end,
        text,
        href: format!("{MAILTO}{text}"),
    })
}

/// The address around the `@` at `at`. Its domain needs a dot and a last
/// part in letters, unlike a `cid:image001.jpg@01DB35B6.3299C5A0`.
fn address_at(s: &str, at: usize) -> Option<std::ops::Range<usize>> {
    let local = |c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-');
    let start = s[..at].trim_end_matches(local).len();
    let start = at - s[start..at].trim_start_matches(['.', '%', '-']).len();
    let after = &s[at + 1..];
    let domain = after
        .find(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '-')))
        .map_or(after, |end| &after[..end])
        .trim_end_matches(['.', '-']);
    let (name, last) = domain.rsplit_once('.')?;
    let valid = start < at
        && !name.is_empty()
        && !name.starts_with(['.', '-'])
        && last.chars().count() >= 2
        && last.chars().all(char::is_alphabetic);
    valid.then_some(start..at + 1 + domain.len())
}

/// Whether `s` starts with `prefix`, ignoring ASCII case.
fn starts_with_ignore_case(s: &str, prefix: &str) -> bool {
    s.get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
}

/// Whether `next` goes on with the copies of the address `line` ends with
/// (see `repeated_address_len`): `a@b.c<mailto:a@b.c`, then
/// `<mailto:a@b.c>>`. Clients wrap a quoted line there, and may quote the
/// rest at another level.
fn continues_address(line: &str, next: &str) -> bool {
    let Some(target) = next.trim_start().strip_prefix('<') else {
        return false;
    };
    if !starts_with_ignore_case(target, MAILTO) {
        return false;
    }
    let target = &target[MAILTO.len()..];
    let last = |s: &str| {
        let at = s.rfind('@')?;
        address_at(s, at).filter(|address| address.end == s.len())
    };
    let line = line.trim_end().trim_end_matches('>');
    last(line).is_some_and(|address| {
        let first = target.find('@').and_then(|at| address_at(target, at));
        first.is_some_and(|first| {
            first.start == 0 && target[first].eq_ignore_ascii_case(&line[address])
        })
    })
}

/// Length of the copies of `address` at the start of `s`, as Outlook writes
/// a linked address, again with each reply:
/// `a@b.c<mailto:a@b.c<mailto:a@b.c%3cmailto:a@b.c>>`, maybe with spaces
/// between them. 0 unless all of it is the same address: text and target
/// that differ must both stay visible.
fn repeated_address_len(s: &str, address: &str) -> usize {
    let copy = |s: &str| {
        (starts_with_ignore_case(s, MAILTO) && starts_with_ignore_case(&s[MAILTO.len()..], address))
            .then_some(MAILTO.len() + address.len())
    };
    let mut rest = s;
    let mut open = 0;
    loop {
        let mut next = rest.trim_start();
        while let Some(after) = next.strip_prefix("%20").filter(|_| open > 0) {
            next = after.trim_start();
        }
        if let Some(len) = next.strip_prefix('<').and_then(copy) {
            open += 1;
            rest = &next[1 + len..];
        } else if open > 0 && next.starts_with('>') {
            open -= 1;
            rest = &next[1..];
        } else if open > 0
            && starts_with_ignore_case(next, "%3c")
            && let Some(len) = copy(&next[3..])
        {
            rest = &next[3 + len..];
        } else {
            break;
        }
    }
    if open == 0 { s.len() - rest.len() } else { 0 }
}

pub fn sample_email() -> ParsedEmail {
    let sample_plain = "Hi Alex,\n\n\
        This is the plain-text alternative of the built-in sample email.\n\n\
        > Press H in a thread (or use the toolbar buttons) to switch between\n\
        > the HTML part and the plain-text part.\n\n\
        Explore GPUI: https://gpui.rs\n";
    ParsedEmail {
        source_label: "Built-in sample (--sample)".to_string(),
        subject: "Weekly Release Digest — HTML and plain-text views".to_string(),
        from: "Bolide Bot <bot@example.com>".to_string(),
        to: "Alex <alex@example.com>".to_string(),
        cc: String::new(),
        date: "2026-12-11T01:00:00Z".to_string(),
        headers: [
            ("From", "Bolide Bot <bot@example.com>"),
            ("To", "Alex <alex@example.com>"),
            ("Subject", "Weekly Release Digest — HTML and plain-text views"),
            ("Date", "2026-12-11T01:00:00Z"),
        ]
        .into_iter()
        .map(|(name, value)| HeaderField {
            name: name.into(),
            value: value.into(),
            raw: value.into(),
        })
        .collect(),
        rich_text: Some(RichBody::from_plain(sample_plain)),
        text_converted: false,
        plain_text: sample_plain.to_string(),
        html: Some(
            r#"<!doctype html>
<html>
<head>
  <meta charset="utf-8" />
  <style>
    body {
      font-family: system-ui, -apple-system, sans-serif;
      background: #f6f8fa;
      color: #1f2328;
      margin: 0;
      padding: 20px;
      line-height: 1.55;
    }
    .card {
      max-width: 640px;
      margin: 0 auto;
      background: #ffffff;
      border: 1px solid #d0d7de;
      border-radius: 10px;
      overflow: hidden;
    }
    .banner {
      background: linear-gradient(135deg, #2563eb, #7c3aed);
      color: #ffffff;
      padding: 20px 24px;
    }
    .content { padding: 20px 24px; }
    .btn {
      display: inline-block;
      background: #2563eb;
      color: #ffffff;
      text-decoration: none;
      padding: 10px 18px;
      border-radius: 6px;
      font-weight: 600;
    }
    table {
      width: 100%;
      border-collapse: collapse;
      margin: 14px 0;
    }
    th, td {
      border: 1px solid #d0d7de;
      padding: 8px 10px;
      text-align: left;
    }
    th { background: #f6f8fa; }
    blockquote {
      border-left: 4px solid #2563eb;
      margin: 14px 0;
      padding: 4px 12px;
      color: #57606a;
    }
  </style>
</head>
<body>
  <div class="card">
    <div class="banner">
      <h1 style="margin:0;font-size:22px;">HTML Email Rendering Comparison</h1>
      <p style="margin:6px 0 0;opacity:0.9;">The HTML view &amp; the plain-text view, side by side</p>
    </div>
    <div class="content">
      <p>Hi <strong>Alex</strong>, here is a typical <em>marketing / newsletter</em> email with CSS layout, tables, and styled buttons.</p>
      <blockquote>
        Compare the HTML view (full CSS layout, gradients, cards, tables, remote images) with the plain-text view (fast, readable text with links and quotes).
      </blockquote>
      <h2>Summary Table</h2>
      <table>
        <thead>
          <tr><th>View</th><th>CSS Support</th><th>Shows</th></tr>
        </thead>
        <tbody>
          <tr><td>HTML</td><td>Full CSS layout</td><td>The email as designed</td></tr>
          <tr><td>Plain text</td><td>None</td><td>Text, links and quotes</td></tr>
        </tbody>
      </table>
      <ul>
        <li>Pass a Maildir file: <code>cargo run -- ~/Mail/INBOX/cur/171234...:2,S</code></li>
        <li>Or pass a Maildir folder: <code>cargo run -- ~/Mail/INBOX</code></li>
      </ul>
      <p>
        <strong>Remote image test:</strong> click <em>Load Remote Images</em> in the toolbar to allow HTTPS images in the HTML view:<br />
        <img src="https://www.rust-lang.org/static/images/rust-logo-blk.svg" alt="Remote Rust logo (blocked until allowed)" width="48" height="48" style="margin-top:8px;" />
      </p>
      <p style="margin-top:18px;">
        <a class="btn" href="https://gpui.rs">Explore GPUI</a>
      </p>
    </div>
  </div>
</body>
</html>"#
                .to_string(),
        ),
        attachments: Vec::new(),
        inline_images: false,
        events: Vec::new(),
        signed: false,
        encrypted: false,
        partly_encrypted: false,
        decrypted: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multipart_mail_with_cid_image() {
        let raw = concat!(
            "From: Alice <alice@example.com>\r\n",
            "To: Bob <bob@example.com>\r\n",
            "Subject: Hello HTML\r\n",
            "Date: Fri, 11 Dec 2026 01:00:00 +0000\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: multipart/related; boundary=\"BOUND\"\r\n",
            "\r\n",
            "--BOUND\r\n",
            "Content-Type: text/html; charset=utf-8\r\n",
            "\r\n",
            "<h1>Hi!</h1><img src=\"cid:logo123\">\r\n",
            "--BOUND\r\n",
            "Content-Type: image/png\r\n",
            "Content-Transfer-Encoding: base64\r\n",
            "Content-ID: <logo123>\r\n",
            "\r\n",
            "iVBORw0KGgo=\r\n",
            "--BOUND--\r\n"
        );

        let parsed = parse_rfc822(raw.as_bytes(), "test.eml".into()).unwrap();
        assert_eq!(parsed.subject, "Hello HTML");
        assert_eq!(parsed.from, "Alice <alice@example.com>");
        assert_eq!(parsed.to, "Bob <bob@example.com>");
        let html = parsed.html.as_deref().expect("expected HTML part");
        assert!(html.contains("data:image/png;base64,iVBORw0KGgo="));
        // HTML-only emails still provide a converted plain-text view for TextView.
        let text_html = parsed
            .rich_text
            .expect("expected HTML-to-text fallback")
            .html();
        assert!(text_html.contains("Hi!"));
        assert!(!text_html.contains("<h1>"));
    }

    #[test]
    fn formats_plain_text_with_quotes_and_links() {
        let html = plain_text_to_rich_html(
            "Hello there!\nSee https://gpui.rs.\n\n> Previous message\n> line 2\n",
        );
        assert!(html.contains(
            "<p>Hello there!<br>See <a href=\"https://gpui.rs\">https://gpui.rs</a>.</p>"
        ));
        assert!(html.contains("<blockquote><p>Previous message<br>line 2</p></blockquote>"));
    }

    #[test]
    fn empty_quote_lines_are_one_gap_in_one_quote() {
        // Double-spaced by a mail client, as `>>` lines often are.
        let html = plain_text_to_rich_html(
            "On Monday:\r\n\r\n>>\r\n\r\n>> \r\n\r\n>> Hi,\r\n\r\n>>\r\n\r\n>> bye\r\n> A.\r\n>\r\n\r\nMine",
        );
        assert_eq!(
            html,
            "<p>On Monday:</p><blockquote><blockquote><p>Hi,</p><p>bye</p></blockquote><p>A.</p></blockquote><p>Mine</p>"
        );
    }

    #[test]
    fn links_email_addresses() {
        let html = |line: &str| {
            let mut out = String::new();
            linkify_and_escape(line, &mut out);
            out
        };
        let a = "<a href=\"mailto:a.b@x.bg\">a.b@x.bg</a>";
        assert_eq!(html("Write to a.b@x.bg."), format!("Write to {a}."));
        assert_eq!(html("Ann <a.b@x.bg>, hi"), format!("Ann &lt;{a}&gt;, hi"));
        assert_eq!(
            html("mailto:a.b@x.bg?subject=Hi&cc=c@x.bg)"),
            "<a href=\"mailto:a.b@x.bg?subject=Hi&amp;cc=c@x.bg\">\
             mailto:a.b@x.bg?subject=Hi&amp;cc=c@x.bg</a>)"
        );
        assert_eq!(
            html("a.b@x.bg or https://x.bg/@me"),
            format!("{a} or <a href=\"https://x.bg/@me\">https://x.bg/@me</a>")
        );
        for text in [
            "[cid:image001.jpg@01DB35B6.3299C5A0]",
            "@me",
            "a@b",
            "a @ b.bg",
            "a@.bg",
        ] {
            assert_eq!(html(text), text);
        }
    }

    #[test]
    fn repeated_addresses_are_one_link_unless_they_differ() {
        let html = |line: &str| {
            let mut out = String::new();
            linkify_and_escape(line, &mut out);
            out
        };
        let a = "<a href=\"mailto:a.b@x.bg\">a.b@x.bg</a>";
        assert_eq!(html("a.b@x.bg<mailto:A.B@x.bg>."), format!("{a}."));
        assert_eq!(
            html("Ann <a.b@x.bg<mailto:a.b@x.bg<mailto:a.b@x.bg%3cmailto:a.b@x.bg>>> wrote:"),
            format!("Ann &lt;{a}&gt; wrote:")
        );
        assert_eq!(
            html("<a.b@x.bg <mailto:a.b@x.bg<mailto:a.b@x.bg%20%3cmailto:a.b@x.bg>>> wrote"),
            format!("&lt;{a}&gt; wrote")
        );
        assert_eq!(
            html("a.b@x.bg<mailto:a.b@x.bg><mailto:evil@y.bg>"),
            format!("{a}&lt;<a href=\"mailto:evil@y.bg\">mailto:evil@y.bg</a>&gt;")
        );
        // Another target, a longer one, parameters, a missing `>`: all shown.
        for tail in [
            "<mailto:evil@y.bg>",
            "<mailto:a.b@x.bg.evil.com>",
            "<mailto:a.b@x.bg<mailto:evil@y.bg>>",
            "<mailto:a.b@x.bg?cc=evil@y.bg>",
            "<mailto:a.b@x.bg",
        ] {
            let out = html(&format!("a.b@x.bg{tail}"));
            assert!(out.starts_with(&format!("{a}&lt;")), "{out}");
            let shown = out.replace("</a>", "");
            let shown: String = shown
                .split("<a href=\"")
                .map(|part| part.split_once("\">").map_or(part, |(_, text)| text))
                .collect();
            assert_eq!(shown, escape_html(&format!("a.b@x.bg{tail}")));
        }
    }

    #[test]
    fn repeated_web_links_are_one_link_unless_they_differ() {
        let html = |line: &str| {
            let mut out = String::new();
            linkify_and_escape(line, &mut out);
            out
        };
        let link = |href: &str, text: &str| format!("<a href=\"{href}\">{text}</a>");
        for (line, href, text) in [
            ("x.bg<https://x.bg>", "https://x.bg", "x.bg"),
            (
                "www.X.bg <http://www.x.bg/>",
                "http://www.x.bg/",
                "www.X.bg",
            ),
            (
                "x.bg/a?b (https://x.bg/a?b)",
                "https://x.bg/a?b",
                "x.bg/a?b",
            ),
            (
                "https://x.bg/a [ https://x.bg/a/ ]",
                "https://x.bg/a",
                "https://x.bg/a",
            ),
            ("https://x.bg<https://x.bg>", "https://x.bg", "https://x.bg"),
        ] {
            assert_eq!(
                html(&format!("(Виж {line}, y.")),
                format!("(Виж {}, y.", link(href, text))
            );
        }
        assert_eq!(
            html("x.bg<https://x.bg> y.bg<https://y.bg>"),
            format!(
                "{} {}",
                link("https://x.bg", "x.bg"),
                link("https://y.bg", "y.bg")
            )
        );
        // Another host, path or scheme, more of a name, no closing bracket:
        // all shown.
        for line in [
            "x.bg<https://evil.com>",
            "x.bg<https://x.bg.evil.com>",
            "x.bg<https://x.bg@evil.com>",
            "x.bg<https://www.x.bg>",
            "x.bg/A<https://x.bg/a>",
            "x.bg<https://x.bg/?utm=1>",
            "https://x.bg<http://x.bg>",
            "ax.bg<https://x.bg>",
            "a@x.bg<https://x.bg>",
            "x.bg<https://x.bg",
            "x.bg<https://x.bg and more>",
            "x.bg, <https://x.bg>",
        ] {
            let out = html(line).replace("</a>", "");
            let shown: String = out
                .split("<a href=\"")
                .map(|part| part.split_once("\">").map_or(part, |(_, text)| text))
                .collect();
            assert_eq!(shown, escape_html(line));
        }

        let joined = plain_text_to_rich_html("> https://x.bg/a \r\n> <https://x.bg/a> ok");
        let a = link("https://x.bg/a", "https://x.bg/a");
        assert_eq!(joined, format!("<blockquote><p>{a} ok</p></blockquote>"));
        let apart = plain_text_to_rich_html("x.bg\n<https://y.bg>");
        assert!(apart.contains("x.bg<br>&lt;<a"), "{apart}");
    }

    #[test]
    fn repeated_addresses_wrapped_onto_the_next_line_are_joined() {
        let a = "<a href=\"mailto:a@x.bg\">a@x.bg</a>";
        assert_eq!(
            plain_text_to_rich_html(
                ">> From: Ann <a@x.bg<mailto:a@x.bg\r\n\r\n>\r\n\r\n\
                 > <mailto:a@x.bg%3cmailto:a@x.bg>>>\r\n>> Sent: now"
            ),
            format!(
                "<blockquote><blockquote><p>From: Ann &lt;{a}&gt;<br>Sent: now</p>\
                 </blockquote></blockquote>"
            )
        );
        assert_eq!(
            plain_text_to_rich_html("a@x.bg<mailto:a@x.bg> \n   <mailto:A@x.bg> wrote:"),
            format!("<p>{a} wrote:</p>")
        );
        // Another address stays on its own line.
        for next in [
            "<mailto:b@x.bg>",
            "<mailto:a@x.bg.evil.com>",
            "a@x.bg",
            "<a@x.bg>",
        ] {
            let html = plain_text_to_rich_html(&format!("a@x.bg\n{next}"));
            assert!(html.starts_with(&format!("<p>{a}<br>")), "{html}");
        }
    }

    #[test]
    fn converted_html_keeps_emphasis_rules_and_gaps() {
        let html = "<div>Hi</div><div>&nbsp;</div><p style=\"margin:0\"><b>Ann &amp; co</b></p>\
            <p style=\"margin:0\"><a href=\"https://x.bg\"><i>x.bg</i></a></p><hr>\
            <div><b>From:</b> Bo &lt;b@x.bg&gt;</div><blockquote>q<hr>r</blockquote>";
        let rule = format!("<table><tr><td>{}</td></tr></table>", html2text::RULE);
        assert_eq!(
            RichBody::new(converted_lines(&html2text::convert(html), 0)).html(),
            format!(
                "<p>Hi</p><p><b>Ann &amp; co</b><br><a href=\"https://x.bg\"><i>x.bg</i></a></p>\
                 {rule}<p><b>From:</b> Bo &lt;<a href=\"mailto:b@x.bg\">b@x.bg</a>&gt;</p>\
                 <blockquote><p>q</p>{rule}<p>r</p></blockquote>"
            )
        );
    }

    #[test]
    fn long_quotes_fold() {
        let quote: String = (1..=30).map(|i| format!("> line {i}\n")).collect();
        let text = format!("Hi\n{quote}\nmine\n> short\n");
        let body = RichBody::from_plain(&text);
        assert_eq!(body.folds(), 1);
        assert!(!body.html().contains(FOLD_SCHEME));

        let folded = body.folded_html(&HashSet::new());
        assert!(
            folded.contains(
                "line 5</p><p><a href=\"bolide-quote:0\"><i>▸ Show 25 more lines</i></a></p>\
                 </blockquote><p>mine</p><blockquote><p>short</p></blockquote>"
            ),
            "{folded}"
        );
        assert!(!folded.contains("line 6"));

        let open = body.folded_html(&HashSet::from([0]));
        assert!(
            open.contains(
                "line 5</p><p><a href=\"bolide-quote:0\"><i>▾ Hide 25 lines</i></a></p><p>line 6"
            ),
            "{open}"
        );
        assert!(open.contains("line 30</p></blockquote><p>mine</p>"));

        let at = |s: &str| text.find(s).unwrap();
        assert_eq!(body.fold_at(at("line 5\n")), None);
        assert_eq!(body.fold_at(at("line 6\n")), Some(0));
        assert_eq!(body.fold_at(at("line 30")), Some(0));
        assert_eq!(body.fold_at(at("mine")), None);

        // All quote, or short: nothing to fold.
        assert_eq!(RichBody::from_plain(&quote).folds(), 0);
        assert_eq!(RichBody::from_plain("Hi\n> a\n> b").folds(), 0);
        // A few very long lines count as the rows they take.
        let long = format!("Hi\n{}", format!("> {}\n", "word ".repeat(200)).repeat(4));
        assert_eq!(RichBody::from_plain(&long).folds(), 1);
        // One quote in several levels is one fold; in converted HTML too.
        let levels: String = (0..30)
            .map(|i| format!("{} x\n", ">".repeat(i % 3 + 1)))
            .collect();
        assert_eq!(RichBody::from_plain(&format!("Hi\n{levels}")).folds(), 1);
        let html = format!(
            "<p>Hi</p><blockquote>{}</blockquote>",
            "<div>q</div>".repeat(30)
        );
        let conv = html2text::convert(&html);
        let body = RichBody::new(converted_lines(&conv, 10));
        assert_eq!(body.folds(), 1);
        assert_eq!(body.fold_at(10 + conv.text.len() - 1), Some(0));
    }

    #[test]
    fn unquoted_history_folds_below_its_header() {
        let old: String = (1..=30).map(|i| format!("old {i}\n")).collect();
        let folded = |text: &str| {
            let body = RichBody::from_plain(text).fold_history();
            (body.folds(), body.folded_html(&HashSet::new()))
        };
        let header = "From: Ann <a@x.bg>\nSent: Monday\nTo: Bo; Cy;\n Di\nSubject: Re: x\n";
        let (folds, html) = folded(&format!("Thanks\n\n{header}\n{old}\n> {old}"));
        assert_eq!(folds, 1);
        assert!(
            html.ends_with(
                "Subject: Re: x</p><p><a href=\"bolide-quote:0\">\
                 <i>▸ Show 60 more lines</i></a></p>"
            ),
            "{html}"
        );
        // Bulgarian, with bold labels, after a separator.
        let bg = "*От:* Ann\n*Изпратено:* 17 декември\n*До:* Bo\n*Тема:* x\n";
        assert_eq!(folded(&format!("Hi\n_______\n{bg}{old}")).0, 1);
        // Converted from HTML.
        let conv = format!(
            "<p>Hi</p><hr><div><b>From:</b> Ann<br><b>Sent:</b> x<br><b>To:</b> Bo</div>{}",
            "<div>old</div>".repeat(30)
        );
        let body = RichBody::new(converted_lines(&html2text::convert(&conv), 0)).fold_history();
        assert_eq!(body.folds(), 1);

        // Nothing written above it, a forwarded message, a short one, and
        // text that only looks like a header.
        for text in [
            format!("{header}{old}"),
            format!("-----Original Message-----\n{header}{old}"),
            format!("See\n---------- Forwarded message ---------\n{header}{old}"),
            format!("Hi\n{header}old\n"),
            format!("Hi\nFrom: the start\n{old}"),
        ] {
            assert_eq!(folded(&text).0, 0, "{text}");
        }
        assert!(is_forward("FW: Re: x") && is_forward("Препр: x"));
        assert!(!is_forward("Re: FW: x") && !is_forward("Проект"));
    }

    #[test]
    fn a_mail_link_cannot_fold_quotes() {
        let html = "<p><a href=\"bolide-quote:0\">x</a> bolide-quote:0</p>";
        let body = RichBody::new(converted_lines(&html2text::convert(html), 0));
        assert!(!body.html().contains("href"));
        assert!(!plain_text_to_rich_html("<a href=\"bolide-quote:0\">").contains("<a "));
    }

    #[test]
    fn quote_levels_nest() {
        assert_eq!(
            plain_text_to_rich_html(">>> c\n> > b\n>a > b\n>> b\nme"),
            "<blockquote><blockquote><blockquote><p>c</p></blockquote><p>b</p></blockquote>\
             <p>a &gt; b</p><blockquote><p>b</p></blockquote></blockquote><p>me</p>"
        );
        let deep = plain_text_to_rich_html(&format!("{} x", ">".repeat(500)));
        assert_eq!(deep.matches("<blockquote>").count(), MAX_QUOTE_LEVEL);
        assert!(deep.contains("<p>x</p>"));
    }

    #[test]
    fn groups_the_paragraphs_of_very_long_text_only() {
        for (mark, open, close) in [
            ("", "<p>", "</p>"),
            ("> ", "<blockquote><p>", "</p></blockquote>"),
        ] {
            let html = |n: usize| {
                let text: String = (0..n).map(|i| format!("{mark}Line {i}\n\n")).collect();
                plain_text_to_rich_html(&text)
            };

            let short = html(MANY_PARAGRAPHS);
            assert_eq!(short.matches("<p>").count(), MANY_PARAGRAPHS);
            assert!(!short.contains("<br>"));

            let long = html(1000);
            assert_eq!(long.matches("<p>").count(), 1000 / PARAGRAPHS_PER_BLOCK);
            assert_eq!(long.matches("</p>").count(), 1000 / PARAGRAPHS_PER_BLOCK);
            assert!(long.starts_with(&format!("{open}Line 0<br><br>Line 1<br><br>")));
            assert!(long.contains("Line 9</p><p>Line 10<br><br>"));
            assert!(long.ends_with(&format!("Line 999{close}")));
        }
    }

    #[test]
    fn plain_text_only_email_has_no_html_part() {
        let raw = concat!(
            "From: Alice <alice@example.com>\r\n",
            "To: Bob <bob@example.com>\r\n",
            "Subject: Plain text only\r\n",
            "Date: Fri, 11 Dec 2026 01:00:00 +0000\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: text/plain; charset=utf-8\r\n",
            "\r\n",
            "Hi Bob,\r\n",
            "Check https://gpui.rs\r\n",
            "\r\n",
            "> Quoted line\r\n"
        );

        let parsed = parse_rfc822(raw.as_bytes(), "plain.eml".into()).unwrap();
        assert!(
            parsed.html.is_none(),
            "plain-text-only email must not expose an HTML part"
        );
        let text_html = parsed.rich_text.expect("expected text part").html();
        assert!(text_html.contains("<blockquote><p>Quoted line</p></blockquote>"));
        assert!(text_html.contains("<a href=\"https://gpui.rs\">https://gpui.rs</a>"));
    }

    #[test]
    fn multipart_alternative_exposes_both_html_and_text_separately() {
        let raw = concat!(
            "From: Alice <alice@example.com>\r\n",
            "To: Bob <bob@example.com>\r\n",
            "Subject: Both parts\r\n",
            "Date: Fri, 11 Dec 2026 01:00:00 +0000\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: multipart/alternative; boundary=\"ALT\"\r\n",
            "\r\n",
            "--ALT\r\n",
            "Content-Type: text/plain; charset=utf-8\r\n",
            "\r\n",
            "Plain version here\r\n",
            "--ALT\r\n",
            "Content-Type: text/html; charset=utf-8\r\n",
            "\r\n",
            "<h1>HTML version here</h1>\r\n",
            "--ALT--\r\n"
        );

        let parsed = parse_rfc822(raw.as_bytes(), "alt.eml".into()).unwrap();
        let html = parsed.html.as_deref().expect("expected HTML part");
        let text_html = parsed.rich_text.expect("expected text part").html();
        assert!(html.contains("<h1>HTML version here</h1>"));
        assert!(!parsed.text_converted);
        assert!(text_html.contains("Plain version here"));
        assert!(!text_html.contains("HTML version here"));
    }

    #[test]
    fn html_only_email_converts_to_clean_plain_text_with_links() {
        let raw = concat!(
            "From: Alerts <alerts@example.com>\r\n",
            "To: Alex <alex@example.com>\r\n",
            "Subject: HTML only alert\r\n",
            "Date: Fri, 11 Dec 2026 01:00:00 +0000\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: text/html; charset=utf-8\r\n",
            "\r\n",
            "<div style=\"display:none\">secret preheader</div>\r\n",
            "<p>Check <a href=\"https://example.com/alerts\">View Alert</a> now.</p>\r\n",
            "<blockquote>Previous alert</blockquote>\r\n"
        );

        let parsed = parse_rfc822(raw.as_bytes(), "alert.eml".into()).unwrap();
        assert!(parsed.html.is_some());
        let text_html = parsed
            .rich_text
            .expect("expected converted plain-text fallback")
            .html();
        assert!(parsed.text_converted);
        assert!(!text_html.contains("secret preheader"));
        assert!(text_html.contains(
            "View Alert <a href=\"https://example.com/alerts\">[example.com/alerts]</a>"
        ));
        assert!(text_html.contains("<blockquote><p>Previous alert</p></blockquote>"));
    }

    #[test]
    fn extracts_attachments_excluding_cid_inline_and_signatures() {
        let raw = concat!(
            "From: Alice <alice@example.com>\r\n",
            "To: Bob <bob@example.com>\r\n",
            "Subject: With attachments\r\n",
            "Date: Fri, 11 Dec 2026 01:00:00 +0000\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: multipart/mixed; boundary=\"MIX\"\r\n",
            "\r\n",
            "--MIX\r\n",
            "Content-Type: text/html; charset=utf-8\r\n",
            "\r\n",
            "<p>See attached <img src=\"cid:inline1\"></p>\r\n",
            "--MIX\r\n",
            "Content-Type: image/png; name=\"logo.png\"\r\n",
            "Content-Disposition: inline; filename=\"logo.png\"\r\n",
            "Content-ID: <inline1>\r\n",
            "Content-Transfer-Encoding: base64\r\n",
            "\r\n",
            "iVBORw0KGgo=\r\n",
            "--MIX\r\n",
            "Content-Type: application/pdf; name=\"report.pdf\"\r\n",
            "Content-Disposition: attachment; filename=\"report.pdf\"\r\n",
            "Content-Transfer-Encoding: base64\r\n",
            "\r\n",
            "JVBERi0xLjQK\r\n",
            "--MIX\r\n",
            "Content-Type: application/pgp-signature; name=\"signature.asc\"\r\n",
            "Content-Disposition: attachment; filename=\"signature.asc\"\r\n",
            "\r\n",
            "-----BEGIN PGP SIGNATURE-----\r\n",
            "--MIX--\r\n"
        );

        let parsed = parse_rfc822(raw.as_bytes(), "att.eml".into()).unwrap();
        assert_eq!(parsed.attachments.len(), 1);
        assert_eq!(parsed.attachments[0].index, 0);
        assert_eq!(parsed.attachments[0].name, "report.pdf");
        assert_eq!(parsed.attachments[0].mime, "application/pdf");
        assert_eq!(parsed.attachments[0].size, 9);
    }

    #[test]
    fn separate_pieces_of_both_kinds_show_in_both_views() {
        let mail = |kind: &str, parts: &[(&str, &str)]| {
            let parts: String = parts
                .iter()
                .map(|(mime, text)| format!("--B\r\nContent-Type: {mime}\r\n\r\n{text}\r\n"))
                .collect();
            let raw = format!(
                "From: a@x.bg\r\nMIME-Version: 1.0\r\n\
                 Content-Type: multipart/{kind}; boundary=\"B\"\r\n\r\n{parts}--B--\r\n"
            );
            parse_rfc822(raw.as_bytes(), String::new()).unwrap()
        };
        let (note, letter) = (
            ("text/plain", "My <note>"),
            ("text/html", "<p>The <b>letter</b></p>"),
        );

        let email = mail("mixed", &[note, letter, ("text/plain", "> Footer")]);
        let html = email.html.unwrap();
        let at = |s: &str| html.find(s).unwrap_or_else(|| panic!("no {s} in {html}"));
        assert!(at("<p>My &lt;note&gt;</p>") < at("<p>The <b>letter</b></p>"));
        assert!(at("letter") < at("<blockquote><p>Footer</p></blockquote>"));
        assert_eq!(email.plain_text, "My <note>\n\nThe letter\n\n> Footer");
        assert!(!email.text_converted);
        let rich = email.rich_text.unwrap();
        assert_eq!(
            rich.html(),
            "<p>My &lt;note&gt;</p><p>The <b>letter</b></p><blockquote><p>Footer</p></blockquote>"
        );
        let starts: Vec<&str> = rich
            .lines
            .iter()
            .map(|l| &email.plain_text[l.at..])
            .collect();
        assert!(starts[1].starts_with("The letter") && starts[2].starts_with("> Footer"));

        // A blank text version: the text comes from the HTML.
        let email = mail("alternative", &[("text/plain", " "), letter]);
        assert_eq!(email.plain_text, "The letter");
        assert!(email.text_converted);

        // Two versions of one text, or a piece that repeats the other: once.
        let email = mail("alternative", &[("text/plain", "Plain"), letter]);
        assert_eq!(email.html.as_deref(), Some(letter.1));
        assert_eq!(email.plain_text, "Plain");
        let email = mail("mixed", &[("text/plain", "The letter"), letter]);
        assert_eq!(email.html.as_deref(), Some(letter.1));
        assert_eq!(email.plain_text, "The letter");
    }

    #[test]
    fn an_attached_email_never_has_the_id_it_claims() {
        let path = std::env::temp_dir().join(format!("bolide-attached-{}.eml", std::process::id()));
        let raw = "From: Ann <a@x.bg>\r\nTo: b@x.bg\r\nSubject: Hi\r\n\
                   Date: Fri, 11 Dec 2026 01:00:00 +0000\r\nMessage-ID: <real@x.bg>\r\n\r\nText\r\n";
        fs::write(&path, raw).unwrap();
        let (one, two) = (
            attached_thread(&path).unwrap(),
            attached_thread(&path).unwrap(),
        );
        fs::remove_file(&path).unwrap();

        let m = &one.messages[0];
        assert_eq!(
            (m.from.as_str(), m.subject.as_str()),
            ("Ann <a@x.bg>", "Hi")
        );
        assert_eq!(m.date, 1_796_950_800);
        assert!(m.id.contains(' ') && !m.id.contains("real"), "{}", m.id);
        assert_eq!(m.id, one.thread_id);
        assert_ne!(one.thread_id, two.thread_id, "each has its own");
    }

    #[test]
    fn attached_emails_are_named_by_their_subject() {
        let name = |headers: &str, inner: &str| {
            let raw = format!(
                "From: a@x.bg\r\nMIME-Version: 1.0\r\n\
                 Content-Type: multipart/mixed; boundary=\"B\"\r\n\r\n\
                 --B\r\nContent-Type: text/plain\r\n\r\nSee below\r\n\
                 --B\r\nContent-Type: message/rfc822{headers}\r\n\r\n\
                 From: b@x.bg\r\n{inner}\r\nHi\r\n--B--\r\n"
            );
            let attachments = parse_rfc822(raw.as_bytes(), String::new())
                .unwrap()
                .attachments;
            assert_eq!(attachments.len(), 1);
            attachments[0].name.clone()
        };
        let subject = "Subject: =?utf-8?B?0J7RidC1IDI0Lzc=?=\r\n";
        assert_eq!(name("", subject), "Още 24_7.eml");
        let given =
            |name: &str| format!("\r\nContent-Disposition: attachment; filename=\"{name}\"");
        assert_eq!(name(&given("Invoice 5"), subject), "Invoice 5.eml");
        assert_eq!(name(&given("Mail.eml"), subject), "Mail.eml");
        assert_eq!(
            name(&given("../../x.desktop"), subject),
            "_.._x.desktop.eml"
        );
        assert_eq!(name("", ""), "message.eml");
    }

    #[test]
    fn inline_images_go_with_the_text() {
        let b64 = |len: usize| base64::engine::general_purpose::STANDARD.encode(vec![7u8; len]);
        let part = |mime: &str, how: &str, len: usize| {
            format!(
                "--B\r\nContent-Type: {mime}\r\nContent-Disposition: {how}\r\n\
                 Content-ID: <i{len}>\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n",
                b64(len)
            )
        };
        let mail = |parts: &str| {
            format!(
                "From: a@x.bg\r\nMIME-Version: 1.0\r\n\
                 Content-Type: multipart/related; boundary=\"B\"\r\n\r\n\
                 --B\r\nContent-Type: text/html\r\n\r\n<p>Hi <img src=\"cid:i30000\"></p>\r\n\
                 {parts}--B--\r\n"
            )
        };
        let raw = mail(&format!(
            "{}{}{}{}",
            part("image/png", "inline", 500),
            part("image/png", "inline", 30_000),
            part("application/pdf", "inline", 30_001),
            part("image/jpeg", "attachment", 30_002),
        ));
        let msg = parse_message(raw.as_bytes()).unwrap();
        let sizes: Vec<usize> = inline_image_parts(&msg)
            .map(|p| p.decoded().len())
            .collect();
        assert_eq!(sizes, [500, 30_000]);
        let email = parse_rfc822(raw.as_bytes(), String::new()).unwrap();
        assert!(email.inline_images);
        assert_eq!(
            email.attachments.len(),
            1,
            "the images shown aren't attachments"
        );

        let raw = mail(&part("image/png", "attachment", 500));
        assert!(
            !parse_rfc822(raw.as_bytes(), String::new())
                .unwrap()
                .inline_images
        );
    }

    #[test]
    fn extracts_all_headers_in_order_and_decodes_rfc2047() {
        let raw = concat!(
            "Received: from a.example\r\n\tby b.example\r\n",
            "From: Alice <alice@example.com>\r\n",
            "To: Bob <bob@example.com>, Carol <carol@example.com>\r\n",
            "Cc: Dave <dave@example.com>\r\n",
            "Subject: =?UTF-8?B?0JfQtNGA0LDQstC10Lk=?=\r\n",
            "X-Custom-Tag: hello\r\n",
            "\r\n",
            "Body\r\n"
        );
        let parsed = parse_rfc822(raw.as_bytes(), "hdrs.eml".into()).unwrap();
        assert_eq!(parsed.cc, "Dave <dave@example.com>");
        let names: Vec<&str> = parsed.headers.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["Received", "From", "To", "Cc", "Subject", "X-Custom-Tag"]
        );
        assert_eq!(parsed.headers[4].value, "Здравей");
        assert_eq!(parsed.headers[4].raw, "=?UTF-8?B?0JfQtNGA0LDQstC10Lk=?=");
        assert_eq!(parsed.headers[0].value, "from a.example by b.example");
        assert_eq!(parsed.headers[0].raw, "from a.example\n\tby b.example");
        assert_eq!(parsed.headers[5].value, "hello");
    }
}
