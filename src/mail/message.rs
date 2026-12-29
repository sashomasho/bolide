use crate::mail::attachments::{AttachmentMeta, safe_name};
use crate::mail::calendar::{self, CalendarEvent};
use crate::mail::html2text::{self, Converted, Piece};
use anyhow::{Context, Result, bail};
use base64::Engine;
use mail_parser::{AddressList, HeaderForm, Message, MessageParser, MessagePart, PartId, PartKind};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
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
    pub text_html: Option<String>,
    /// Plain-text body (from `text/plain` or converted from HTML via `html2text`),
    /// used for in-thread find and highlighted plain-text rendering.
    pub plain_text: String,
    /// Downloadable/openable MIME attachments (excluding `cid:` inline images and signatures).
    pub attachments: Vec<AttachmentMeta>,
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
    let real_html_parts: Vec<_> = message
        .html_body()
        .filter(|part| matches!(part.kind(), PartKind::Html))
        .filter_map(|part| part.text())
        .filter(|s| !s.trim().is_empty())
        .collect();

    let real_text_parts: Vec<_> = message
        .text_body()
        .filter(|part| matches!(part.kind(), PartKind::Text))
        .filter_map(|part| part.text())
        .filter(|s| !s.trim().is_empty())
        .collect();

    let html = if !real_html_parts.is_empty() {
        Some(inline_cid_images(&message, real_html_parts.join("\n")))
    } else {
        None
    };

    let (text_html, plain_text) = if !real_text_parts.is_empty() {
        let joined = real_text_parts.join("\n\n");
        let rich = plain_text_to_rich_html(&joined);
        (Some(rich), joined)
    } else if !real_html_parts.is_empty() {
        // HTML-only email (no text/plain part): convert HTML to clean plain text
        // with preserved links so `TextView` / `H` always has a readable plain view.
        let mut rich_parts = Vec::new();
        let mut plain_parts = Vec::new();
        for part in &real_html_parts {
            let conv = html2text::convert(part);
            let rich = converted_to_rich_html(&conv);
            if !rich.is_empty() {
                rich_parts.push(rich);
            }
            if !conv.text.is_empty() {
                plain_parts.push(conv.text);
            }
        }
        let text_html = if rich_parts.is_empty() {
            None
        } else {
            Some(rich_parts.join("\n"))
        };
        (text_html, plain_parts.join("\n\n"))
    } else {
        (None, String::new())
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
        text_html,
        plain_text,
        attachments,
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

/// All downloadable/openable attachment parts in document order: every part
/// `mail-parser` classifies as an attachment plus inline/binary parts embedded
/// in body lists (e.g. Apple Mail inline photos), excluding `cid:` inline
/// parts (rendered inside the HTML body) and PGP/S/MIME signature parts.
pub fn attachment_parts<'a>(msg: &'a Message<'a>) -> impl Iterator<Item = MessagePart<'a>> {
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
        .filter(|p| {
            !p.content_disposition().is_some_and(|d| d.is_inline()) || p.content_id().is_none()
        })
        .filter(|p| !is_crypto_wrapper_mime(&part_mime(p)))
        // The ciphertext and its control part are nothing to open.
        .filter(|p| !crate::mail::crypto::inside_encrypted(p))
}

/// Extract attachment metadata in the exact index order used by [`attachment_parts`].
pub fn extract_attachments(msg: &Message<'_>) -> Vec<AttachmentMeta> {
    attachment_parts(msg)
        .enumerate()
        .map(|(index, part)| {
            let name = safe_name(part.attachment_name().unwrap_or(""));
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

/// Builds the HTML of a plain-text body for `TextView`, line by line:
/// paragraphs, and reply quotes as a `<blockquote>` per level.
///
/// Blank lines, and quote lines with nothing but `>`, only separate
/// paragraphs, however many there are, and don't end a quote.
#[derive(Default)]
struct RichText {
    out: String,
    /// The open paragraph's quote level (0: not quoted).
    level: Option<usize>,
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
        if self.level == Some(level) {
            self.out
                .push_str(if self.gap { PARAGRAPH_BREAK } else { "<br>" });
        } else {
            self.go_to_level(level);
            // The lines go in a `<p>` in quotes too: straight in the
            // `<blockquote>`, each line and each `<br>` becomes a block.
            self.out.push_str("<p>");
            self.level = Some(level);
        }
        self.gap = false;
    }

    /// End the open paragraph, then open or close quotes up to `level`,
    /// leaving the ones around both open.
    fn go_to_level(&mut self, level: usize) {
        let open = self.level.take().map_or(0, |open| {
            self.out.push_str("</p>");
            open
        });
        for _ in level..open {
            self.out.push_str("</blockquote>");
        }
        for _ in open..level {
            self.out.push_str("<blockquote>");
        }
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
/// auto-links `http://` / `https://` URLs.
pub(crate) fn plain_text_to_rich_html(text: &str) -> String {
    let mut rich = RichText::default();
    for line in text.lines() {
        if RichText::is_blank(line) {
            rich.blank_line();
            continue;
        }
        let (level, content) = RichText::split_quote(line);
        rich.start_line(level);
        linkify_and_escape(content.trim_end_matches('\r'), &mut rich.out);
    }
    let html = rich.finish();
    if html.is_empty() {
        "<p><em>(Empty email body)</em></p>".to_string()
    } else {
        html
    }
}

/// Format an `html2text::Converted` document into semantic HTML (`<p>`, `<br>`,
/// `<blockquote>`, clickable `<a>`) for native GPUI `TextView`, keeping link
/// targets visible (`text [short-target]`) just like `notmuch-tauri`.
fn converted_to_rich_html(converted: &Converted) -> String {
    // First split the piece stream into logical lines, preserving links inline.
    enum Segment<'a> {
        Text(&'a str),
        Link { text: &'a str, href: &'a str },
    }

    let mut lines: Vec<Vec<Segment<'_>>> = vec![Vec::new()];
    for piece in converted.pieces() {
        match piece {
            Piece::Text(t) => {
                let mut parts = t.split('\n');
                if let Some(first) = parts.next()
                    && !first.is_empty()
                {
                    lines.last_mut().unwrap().push(Segment::Text(first));
                }
                for rest in parts {
                    lines.push(Vec::new());
                    if !rest.is_empty() {
                        lines.last_mut().unwrap().push(Segment::Text(rest));
                    }
                }
            }
            Piece::Link { text, href } => {
                lines.last_mut().unwrap().push(Segment::Link { text, href });
            }
        }
    }

    let mut rich = RichText::default();
    for mut line in lines {
        let is_blank = line.iter().all(|seg| match seg {
            Segment::Text(t) => RichText::is_blank(t),
            Segment::Link { text, .. } => text.trim().is_empty(),
        });
        if is_blank {
            rich.blank_line();
            continue;
        }

        let mut level = 0;
        if let Some(Segment::Text(first)) = line.first_mut() {
            (level, *first) = RichText::split_quote(first);
        }
        rich.start_line(level);

        let out = &mut rich.out;
        for seg in line {
            match seg {
                Segment::Text(t) => linkify_and_escape(t, out),
                Segment::Link { text, href } if html2text::shows_target(text, href) => {
                    out.push_str("<a href=\"");
                    out.push_str(&escape_html(href));
                    out.push_str("\">");
                    out.push_str(&escape_html(text));
                    out.push_str("</a>");
                }
                Segment::Link { text, href } => {
                    out.push_str(&escape_html(text));
                    out.push_str(" <a href=\"");
                    out.push_str(&escape_html(href));
                    out.push_str("\">[");
                    out.push_str(&escape_html(&html2text::short_target(href)));
                    out.push_str("]</a>");
                }
            }
        }
    }
    rich.finish()
}

fn linkify_and_escape(line: &str, out: &mut String) {
    let mut rest = line;
    while let Some(pos) = find_url_start(rest) {
        out.push_str(&escape_html(&rest[..pos]));
        let after = &rest[pos..];
        let end = after
            .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\''))
            .unwrap_or(after.len());
        let raw_url = &after[..end];
        let trimmed_url = raw_url.trim_end_matches(['.', ',', ';', ':', ')', ']', '!', '?']);
        let trailing = &raw_url[trimmed_url.len()..];

        let escaped_url = escape_html(trimmed_url);
        out.push_str("<a href=\"");
        out.push_str(&escaped_url);
        out.push_str("\">");
        out.push_str(&escaped_url);
        out.push_str("</a>");
        out.push_str(&escape_html(trailing));

        rest = &after[end..];
    }
    out.push_str(&escape_html(rest));
}

fn find_url_start(s: &str) -> Option<usize> {
    match (s.find("https://"), s.find("http://")) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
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
        text_html: Some(plain_text_to_rich_html(sample_plain)),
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
            .text_html
            .as_deref()
            .expect("expected HTML-to-text fallback");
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
        let text_html = parsed.text_html.as_deref().expect("expected text part");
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
        let text_html = parsed.text_html.as_deref().expect("expected text part");
        assert!(html.contains("<h1>HTML version here</h1>"));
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
            .text_html
            .as_deref()
            .expect("expected converted plain-text fallback");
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
