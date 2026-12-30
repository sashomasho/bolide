//! Composing, replying, forwarding, saving drafts, and sending mail.
//!
//! 100% compatible with `notmuch-tauri`'s `[compose]` workflow:
//! - Identities come from notmuch (`user.name`, `user.primary_email`, `user.other_email`).
//! - Replies use `notmuch reply --format=json` and smartly blank `From` when none of your
//!   identities were addressed (and you have more than one identity).
//! - Sending pipes to `[compose] sendmail` (default `msmtp --read-envelope-from`) with
//!   recipients after `--`, stripping `Bcc` from outgoing headers while keeping it in the
//!   envelope and in the `Sent` copy (`notmuch insert`).
//! - Saving drafts inserts into `drafts-folder` / `drafts-folders` with `+draft` and safely
//!   removes any superseded `draft_id` (refusing to touch non-draft messages).

use crate::mail::attachments;
use crate::mail::message::{attachment_parts, part_mime};
use crate::mail::notmuch_db;
use lettre::Message;
use lettre::message::header::{
    ContentTransferEncoding, ContentType, Header, HeaderName, HeaderValue,
};
use lettre::message::{
    Attachment, Body, Mailbox, Mailboxes, MessageBuilder, MultiPart, SinglePart,
};
use mail_parser::{AddressList, HeaderValue as MpHeaderValue, Message as MpMessage};
use notmuch::ConfigKey;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Compose / send / draft / signature / external-editor settings from `[compose]`.
///
/// Mirrors `notmuch-tauri`'s `[compose]` schema so both clients can share the
/// same configuration verbatim.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComposeConfig {
    /// Command mail is piped to (recipients passed after `--`).
    /// Default when `None`: `"msmtp --read-envelope-from"`.
    pub sendmail: Option<String>,
    /// Default folder for copies of sent mail (`notmuch insert --folder=...`).
    /// `None` or `""` skips saving a Sent copy.
    pub sent_folder: Option<String>,
    /// Per-From-address Sent folder overrides (lowercased email -> folder, `""` = skip).
    pub sent_folders: BTreeMap<String, String>,
    /// Default folder for saved drafts (`notmuch insert --folder=...`).
    pub drafts_folder: Option<String>,
    /// Per-From-address Drafts folder overrides (lowercased email -> folder).
    pub drafts_folders: BTreeMap<String, String>,
    /// Default signature text (from `signature` or loaded from `signature-file`).
    pub signature: Option<String>,
    /// Per-From-address signature overrides (lowercased email -> text, `""` = none).
    pub signatures: BTreeMap<String, String>,
    /// Start new messages, replies, and forwards with the signature inserted (default `false`).
    pub signature_on: bool,
    /// External editor command (`%f` replaced with file path, else appended).
    /// When `None`, uses `$VISUAL` / `$EDITOR` (or `vi`) in `$TERMINAL` or a detected terminal.
    pub editor: Option<String>,
}

pub const DEFAULT_SENDMAIL: &str = "msmtp --read-envelope-from";

/// How a compose tab was opened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ComposeStart {
    New,
    /// From a `mailto:` link.
    Mailto {
        href: String,
    },
    Reply {
        message_id: String,
        thread_id: String,
        all: bool,
    },
    Forward {
        message_id: String,
        thread_id: String,
        /// Forward the original message whole as a `message/rfc822` attachment.
        attached: bool,
    },
    Draft {
        message_id: String,
        thread_id: String,
    },
}

/// An attachment carried over from an existing message (forwarded message or reopened draft).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Carried {
    pub index: usize,
    pub name: String,
    pub mime: String,
    pub size: usize,
}

/// A local file selected from disk to attach.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalFile {
    pub path: String,
    pub name: String,
    pub mime: String,
    pub size: usize,
}

/// An existing notmuch message attached whole as `message/rfc822`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachedMessage {
    pub id: String,
    pub name: String,
    pub mime: String,
    pub size: usize,
}

/// Editable state of a message being composed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    pub from: String,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub body: String,
    pub in_reply_to: Option<String>,
    pub references: Option<String>,
    /// Notmuch message ID being replied to (tagged `+replied` after sending).
    pub reply_to_id: Option<String>,
    /// Notmuch message ID being forwarded (tagged `+passed` after sending).
    pub forward_of: Option<String>,
    /// Notmuch message ID of the currently saved draft copy (replaced on save / removed on send).
    pub draft_id: Option<String>,
    /// Source message ID for `attachments` (carried over from a forward or reopened draft).
    pub attachments_from: Option<String>,
    #[serde(default)]
    pub attachments: Vec<Carried>,
    #[serde(default)]
    pub messages: Vec<AttachedMessage>,
    #[serde(default)]
    pub files: Vec<LocalFile>,
}

/// Outcome of [`send_draft`].
#[derive(Clone, Debug)]
pub struct SendResult {
    /// Sent folder the copy was inserted into (None if Sent saving is disabled for this address).
    pub saved_to: Option<String>,
    /// Non-fatal error while saving the Sent copy (the email itself was sent).
    pub save_error: Option<String>,
    /// Non-fatal error while removing the old draft copy (the email itself was sent).
    pub draft_error: Option<String>,
    /// Non-fatal error while tagging the original message `+replied`/`+passed`.
    pub tag_error: Option<String>,
}

/// Outcome of [`save_draft`].
#[derive(Clone, Debug)]
pub struct SaveResult {
    /// Notmuch message ID of the newly saved draft (without angle brackets).
    pub id: String,
    /// Maildir folder where the draft was saved.
    pub folder: String,
    /// Non-fatal error while removing the previous draft copy.
    pub cleanup_error: Option<String>,
}

/// All configured sender identities from notmuch (`user.primary_email` first, then `user.other_email`),
/// formatted as `Name <addr>` (or bare `addr` if `user.name` is unset).
pub fn identities() -> Result<Vec<String>, String> {
    let db = notmuch_db::open_ro().map_err(|e| e.to_string())?;
    let name = db
        .config(ConfigKey::UserName)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let mut addrs: Vec<String> = db.config(ConfigKey::PrimaryEmail).into_iter().collect();
    addrs.extend(
        db.config_values(ConfigKey::OtherEmail)
            .into_iter()
            .flatten(),
    );

    let mut out = Vec::new();
    for raw in addrs {
        let addr = raw.trim();
        if addr.is_empty() {
            continue;
        }
        let formatted = match addr.parse() {
            Ok(email) => Mailbox::new(name.clone(), email).to_string(),
            Err(_) => match &name {
                Some(n) => format!("{n} <{addr}>"),
                None => addr.to_string(),
            },
        };
        if !out.contains(&formatted) {
            out.push(formatted);
        }
    }
    Ok(out)
}

/// Build an empty draft pre-filled with the primary identity (if any).
pub fn new_draft() -> Result<Draft, String> {
    let from = identities()?.into_iter().next().unwrap_or_default();
    Ok(Draft {
        from,
        ..Draft::default()
    })
}

/// A draft for a `mailto:` link, from the primary identity (if any).
pub fn mailto_draft(href: &str) -> Result<Draft, String> {
    let from = new_draft()?.from;
    Ok(Draft {
        from,
        ..parse_mailto(href)
    })
}

/// The fields of a `mailto:` link (RFC 6068). The link may be from anyone:
/// only recipients, subject and text are taken, so it can't attach files or
/// set the sender.
fn parse_mailto(href: &str) -> Draft {
    let rest = href.split_once(':').map_or("", |(_, rest)| rest);
    let rest = rest.split('#').next().unwrap_or_default();
    let (to, fields) = rest.split_once('?').unwrap_or((rest, ""));
    let mut draft = Draft::default();
    let add = |list: &mut String, addresses: &str| {
        for address in addresses.split(',') {
            let address = header_text(&percent_decode(address));
            if !address.is_empty() {
                if !list.is_empty() {
                    list.push_str(", ");
                }
                list.push_str(&address);
            }
        }
    };
    add(&mut draft.to, to);
    // Links in plain text may have `&amp;`, copied from HTML.
    for field in fields.replace("&amp;", "&").split('&') {
        let (name, value) = field.split_once('=').unwrap_or((field, ""));
        match percent_decode(name).to_ascii_lowercase().as_str() {
            "to" => add(&mut draft.to, value),
            "cc" => add(&mut draft.cc, value),
            "bcc" => add(&mut draft.bcc, value),
            "subject" => draft.subject = header_text(&percent_decode(value)),
            "body" => {
                draft.body = percent_decode(value)
                    .replace("\r\n", "\n")
                    .replace('\r', "\n")
                    .replace(|c: char| c.is_control() && !matches!(c, '\n' | '\t'), "");
            }
            _ => {}
        }
    }
    draft
}

/// `text` for a one-line field: line breaks and other control characters
/// become spaces.
fn header_text(text: &str) -> String {
    text.replace(char::is_control, " ").trim().to_string()
}

/// Decodes `%41`; a `%` that starts no such code stays, and `+` is a plus.
fn percent_decode(text: &str) -> String {
    let hex = |b: Option<&u8>| b.and_then(|&b| (b as char).to_digit(16));
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(high), Some(low)) = (hex(bytes.get(i + 1)), hex(bytes.get(i + 2)))
        {
            out.push((high * 16 + low) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Deserialize)]
struct NotmuchReply {
    #[serde(rename = "reply-headers")]
    reply_headers: ReplyHeaders,
    original: OriginalMsg,
}

#[derive(Deserialize)]
struct ReplyHeaders {
    #[serde(rename = "From", default)]
    from: String,
    #[serde(rename = "To", default)]
    to: String,
    #[serde(rename = "Cc", default)]
    cc: String,
    #[serde(rename = "Subject", default)]
    subject: String,
    #[serde(rename = "In-reply-to", default)]
    in_reply_to: String,
    #[serde(rename = "References", default)]
    references: String,
}

#[derive(Deserialize)]
struct OriginalMsg {
    #[serde(default)]
    headers: OriginalHeaders,
}

#[derive(Deserialize, Default)]
struct OriginalHeaders {
    #[serde(rename = "From", default)]
    from: String,
    #[serde(rename = "Date", default)]
    date: String,
}

fn notmuch_reply_from(message_id: &str) -> Result<String, String> {
    let query = format!("id:\"{}\"", message_id.replace('"', "\"\""));
    let out = Command::new("notmuch")
        .args(["reply", "--format=json", "--reply-to=sender", "--", &query])
        .output()
        .map_err(|e| format!("could not run notmuch reply: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "notmuch reply failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let parsed: NotmuchReply =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("notmuch reply JSON: {e}"))?;
    Ok(parsed.reply_headers.from)
}

/// Build a reply or reply-all draft for `message_id` using `notmuch reply --format=json`.
pub fn reply_draft(message_id: &str, reply_all: bool) -> Result<Draft, String> {
    let mode = if reply_all {
        "--reply-to=all"
    } else {
        "--reply-to=sender"
    };
    let query = format!("id:\"{}\"", message_id.replace('"', "\"\""));
    let out = Command::new("notmuch")
        .args(["reply", "--format=json", mode, "--", &query])
        .output()
        .map_err(|e| format!("could not run notmuch reply: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "notmuch reply failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let parsed: NotmuchReply =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("notmuch reply JSON: {e}"))?;

    let raw = read_message_parts(message_id)?;
    let msg = crate::mail::message::parse_message(&raw)
        .ok_or_else(|| "could not parse original message".to_string())?;

    let ids = identities()?;
    let hay = addressing_headers(&msg);
    let from = choose_from(&parsed.reply_headers.from, &hay, &ids);

    let orig_text = extract_plain_text(&msg);
    let body = if orig_text.trim().is_empty() {
        String::new()
    } else {
        let who = if !parsed.original.headers.from.trim().is_empty() {
            parsed.original.headers.from.trim().to_string()
        } else {
            format_address(msg.from())
        };
        let when = parsed.original.headers.date.trim();
        let attr = if when.is_empty() {
            format!("{who} wrote:")
        } else {
            format!("On {when}, {who} wrote:")
        };
        format!("\n\n{attr}\n{}", quote(&orig_text))
    };

    let rh = parsed.reply_headers;
    Ok(Draft {
        from,
        to: rh.to,
        cc: rh.cc,
        bcc: String::new(),
        subject: re_subject(&rh.subject),
        body,
        in_reply_to: non_empty(rh.in_reply_to),
        references: non_empty(rh.references),
        reply_to_id: Some(message_id.to_string()),
        ..Draft::default()
    })
}

/// Build a forward draft for `message_id`, either inline (with carried attachments)
/// or with the original attached whole as `message/rfc822`.
pub fn forward_draft(message_id: &str, attached: bool) -> Result<Draft, String> {
    let raw = read_message_parts(message_id)?;
    let msg = crate::mail::message::parse_message(&raw)
        .ok_or_else(|| "could not parse original message".to_string())?;

    let ids = identities()?;
    let suggested = notmuch_reply_from(message_id).unwrap_or_default();
    let from = choose_from(&suggested, &addressing_headers(&msg), &ids);

    let orig_subject = msg.subject().unwrap_or("").trim();
    let subject = fwd_subject(orig_subject);

    if attached {
        let size = raw.len();
        return Ok(Draft {
            from,
            subject,
            forward_of: Some(message_id.to_string()),
            messages: vec![AttachedMessage {
                id: message_id.to_string(),
                name: eml_name(orig_subject),
                mime: "message/rfc822".to_string(),
                size,
            }],
            ..Draft::default()
        });
    }

    let mut header_lines = Vec::new();
    let f = format_address(msg.from());
    if !f.is_empty() {
        header_lines.push(format!("From: {f}"));
    }
    if let Some(d) = msg.date() {
        header_lines.push(format!("Date: {}", d.to_rfc822()));
    }
    if !orig_subject.is_empty() {
        header_lines.push(format!("Subject: {orig_subject}"));
    }
    let t = format_address(msg.to());
    if !t.is_empty() {
        header_lines.push(format!("To: {t}"));
    }
    let c = format_address(msg.cc());
    if !c.is_empty() {
        header_lines.push(format!("Cc: {c}"));
    }

    let orig_text = extract_plain_text(&msg);
    let body = format!(
        "\n\n---------- Forwarded message ----------\n{}\n\n{}",
        header_lines.join("\n"),
        orig_text.trim_end()
    );

    let carried: Vec<Carried> = attachment_parts(&msg)
        .enumerate()
        .map(|(idx, p)| Carried {
            index: idx,
            name: attachments::part_name(&p),
            mime: part_mime(&p),
            size: p.decoded().len(),
        })
        .collect();
    let attachments_from = if carried.is_empty() {
        None
    } else {
        Some(message_id.to_string())
    };

    Ok(Draft {
        from,
        subject,
        body,
        forward_of: Some(message_id.to_string()),
        attachments_from,
        attachments: carried,
        ..Draft::default()
    })
}

/// Reopen an existing message tagged `draft`.
pub fn open_draft(message_id: &str) -> Result<Draft, String> {
    if !is_draft(message_id)? {
        return Err("this message is not tagged draft".to_string());
    }
    let raw = read_message_parts(message_id)?;
    let msg = crate::mail::message::parse_message(&raw)
        .ok_or_else(|| "could not parse draft message".to_string())?;

    let in_reply_to = header_id_list(&msg, "In-Reply-To");
    let references = header_id_list(&msg, "References");
    let reply_to_id = in_reply_to
        .as_deref()
        .and_then(|s| s.split_whitespace().next())
        .map(|s| s.trim_matches(['<', '>']).to_string())
        .filter(|s| !s.is_empty());
    let forward_of = raw_header_text(&msg, "X-Taurid-Forward-Of")
        .map(|s| s.trim().trim_matches(['<', '>']).to_string())
        .filter(|s| !s.is_empty());

    let carried: Vec<Carried> = attachment_parts(&msg)
        .enumerate()
        .map(|(idx, p)| Carried {
            index: idx,
            name: attachments::part_name(&p),
            mime: part_mime(&p),
            size: p.decoded().len(),
        })
        .collect();
    let attachments_from = if carried.is_empty() {
        None
    } else {
        Some(message_id.to_string())
    };

    let body = msg
        .body_text(0)
        .map(|s| s.replace("\r\n", "\n"))
        .unwrap_or_default();

    Ok(Draft {
        from: format_address(msg.from()),
        to: format_address(msg.to()),
        cc: format_address(msg.cc()),
        bcc: format_address(msg.bcc()),
        subject: msg.subject().unwrap_or("").to_string(),
        body,
        in_reply_to,
        references,
        reply_to_id,
        forward_of,
        draft_id: Some(message_id.to_string()),
        attachments_from,
        attachments: carried,
        ..Draft::default()
    })
}

/// Save `draft` into the configured Drafts folder (`notmuch insert +draft -inbox -unread -new`),
/// removing any previously saved `draft_id` copy.
pub fn save_draft(d: &Draft, config: &ComposeConfig) -> Result<SaveResult, String> {
    if d.from.trim().is_empty() {
        return Err("choose a From address before saving a draft".to_string());
    }
    let from: Mailbox = d.from.trim().parse().map_err(|e| format!("From: {e}"))?;
    let folder = folder_for(
        &config.drafts_folders,
        config.drafts_folder.as_ref(),
        from.email.as_ref(),
    )
    .ok_or_else(|| {
        format!(
            "no drafts-folder configured for {} (set [compose] drafts-folder in config.toml)",
            from.email
        )
    })?;

    let id = message_id(from.email.domain());
    let clean_id = id.trim_matches(['<', '>']).to_string();
    let files = load_attachments(d)?;
    let msg = build(d, &from, &id, SystemTime::now(), Variant::Draft, &files)?;

    insert(&folder, &["+draft", "-inbox", "-unread", "-new"], &msg)
        .map_err(|e| format!("saving draft failed: {e}"))?;

    let cleanup_error = d
        .draft_id
        .as_deref()
        .filter(|old| *old != clean_id)
        .and_then(|old| remove_draft(old).err());

    Ok(SaveResult {
        id: clean_id,
        folder,
        cleanup_error,
    })
}

/// Send `draft` via `[compose] sendmail`, optionally file a Sent copy, tag the original
/// message (`+replied` or `+passed`), and delete any superseded saved draft.
pub fn send_draft(d: &Draft, config: &ComposeConfig) -> Result<SendResult, String> {
    if d.from.trim().is_empty() {
        return Err("choose a From address".to_string());
    }
    let from: Mailbox = d.from.trim().parse().map_err(|e| format!("From: {e}"))?;
    let id = message_id(from.email.domain());
    let date = SystemTime::now();
    let files = load_attachments(d)?;
    let outgoing = build(d, &from, &id, date, Variant::Outgoing, &files)?;
    let recipients: Vec<String> = outgoing
        .envelope()
        .to()
        .iter()
        .map(|a| a.to_string())
        .collect();
    if recipients.is_empty() {
        return Err("no recipients: fill in To, Cc, or Bcc".to_string());
    }

    let cmd = config.sendmail.as_deref().unwrap_or(DEFAULT_SENDMAIL);
    let mut words = cmd.split_whitespace();
    let program = words.next().ok_or("[compose] sendmail is empty")?;
    let mut args: Vec<String> = words.map(str::to_string).collect();
    args.push("--".to_string());
    args.extend(recipients);
    pipe(program, &args, &lf(&outgoing.formatted())).map_err(|e| format!("sending failed: {e}"))?;

    let folder = folder_for(
        &config.sent_folders,
        config.sent_folder.as_ref(),
        from.email.as_ref(),
    );
    let (saved_to, save_error) = match folder {
        None => (None, None),
        Some(f) => match build(d, &from, &id, date, Variant::Sent, &files) {
            Ok(copy) => match insert(&f, &["+sent", "-inbox", "-unread", "-new"], &copy) {
                Ok(()) => (Some(f), None),
                Err(e) => (None, Some(e)),
            },
            Err(e) => (None, Some(e)),
        },
    };

    let draft_error = d
        .draft_id
        .as_deref()
        .and_then(|old| remove_draft(old).err());

    let tag_error = tag_origin_after_send(d).err();

    Ok(SendResult {
        saved_to,
        save_error,
        draft_error,
        tag_error,
    })
}

fn tag_origin_after_send(d: &Draft) -> Result<(), String> {
    let pairs: Vec<(&str, &str)> = [
        (d.reply_to_id.as_deref(), "replied"),
        (d.forward_of.as_deref(), "passed"),
    ]
    .into_iter()
    .filter_map(|(id, tag)| id.filter(|s| !s.is_empty()).map(|s| (s, tag)))
    .collect();
    if pairs.is_empty() {
        return Ok(());
    }
    let db = notmuch_db::open_rw().map_err(|e| e.to_string())?;
    for (orig, tag) in pairs {
        if let Some(msg) = db
            .find_message(orig)
            .map_err(|e| format!("notmuch find_message: {e}"))?
        {
            notmuch_db::check_tags([&tag.to_string()]).map_err(|e| e.to_string())?;
            msg.add_tag(tag)
                .map_err(|e| format!("tagging original +{tag}: {e}"))?;
        }
    }
    Ok(())
}

/// Inspect local disk files chosen to attach.
pub fn local_files(paths: &[PathBuf]) -> Result<Vec<LocalFile>, String> {
    let mut out = Vec::with_capacity(paths.len());
    for p in paths {
        let meta = fs::metadata(p).map_err(|e| format!("{}: {e}", p.display()))?;
        if !meta.is_file() {
            return Err(format!("{} is not a file", p.display()));
        }
        let name = p
            .file_name()
            .and_then(|n| n.to_str())
            .map(attachments::safe_name)
            .unwrap_or_else(|| "attachment".to_string());
        let mime = guess_mime(p);
        out.push(LocalFile {
            path: p.to_string_lossy().into_owned(),
            name,
            mime,
            size: meta.len() as usize,
        });
    }
    Ok(out)
}

fn guess_mime(path: &Path) -> String {
    // Magic-byte sniffing for common binary formats first (up to 64 bytes).
    if let Ok(mut f) = fs::File::open(path) {
        use std::io::Read;
        let mut head = [0u8; 64];
        if let Ok(n) = f.read(&mut head) {
            let b = &head[..n];
            if b.starts_with(b"\x89PNG\r\n\x1a\n") {
                return "image/png".to_string();
            }
            if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
                return "image/jpeg".to_string();
            }
            if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
                return "image/gif".to_string();
            }
            if b.len() >= 12 && &b[..4] == b"RIFF" && &b[8..12] == b"WEBP" {
                return "image/webp".to_string();
            }
            if b.starts_with(b"%PDF-") {
                return "application/pdf".to_string();
            }
            if b.starts_with(&[0x1F, 0x8B]) {
                return "application/gzip".to_string();
            }
            if b.starts_with(b"PK\x03\x04") {
                // Defer to extension for docx/xlsx/odt/etc., else zip.
                if let Some(ext_mime) = mime_from_extension(path) {
                    return ext_mime.to_string();
                }
                return "application/zip".to_string();
            }
        }
    }
    mime_from_extension(path)
        .unwrap_or("application/octet-stream")
        .to_string()
}

pub(super) fn mime_from_extension(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "txt" | "log" | "rs" | "toml" | "yaml" | "yml" | "ini" | "conf" | "sh" | "py" | "js"
        | "ts" | "c" | "h" | "cpp" | "patch" | "diff" => "text/plain",
        "md" | "markdown" => "text/markdown",
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "csv" => "text/csv",
        "json" => "application/json",
        "xml" => "application/xml",
        "pdf" => "application/pdf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "mp3" => "audio/mpeg",
        "ogg" => "audio/ogg",
        "wav" => "audio/wav",
        "flac" => "audio/flac",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "zip" => "application/zip",
        "tar" => "application/x-tar",
        "gz" | "tgz" => "application/gzip",
        "xz" => "application/x-xz",
        "zst" => "application/zstd",
        "7z" => "application/x-7z-compressed",
        "doc" => "application/msword",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xls" => "application/vnd.ms-excel",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "ppt" => "application/vnd.ms-powerpoint",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "odt" => "application/vnd.oasis.opendocument.text",
        "ods" => "application/vnd.oasis.opendocument.spreadsheet",
        "eml" => "message/rfc822",
        "ics" => "text/calendar",
        "vcf" => "text/vcard",
        _ => return None,
    })
}

/// Remove a previously saved draft from disk & notmuch index, refusing to touch
/// anything that is not tagged `draft`.
pub fn remove_draft(message_id: &str) -> Result<(), String> {
    if !is_draft(message_id)? {
        return Err(format!("refusing to remove non-draft message {message_id}"));
    }
    let db = notmuch_db::open_rw().map_err(|e| e.to_string())?;
    let Some(msg) = db
        .find_message(message_id)
        .map_err(|e| format!("notmuch find_message: {e}"))?
    else {
        return Ok(());
    };
    let paths =
        notmuch_db::message_paths(&msg).ok_or("the draft's file name is not valid UTF-8")?;
    for path in &paths {
        if path.as_os_str().is_empty() {
            continue;
        }
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("removing {}: {e}", path.display())),
        }
        let _ = db.remove_message(path);
    }
    Ok(())
}

fn is_draft(message_id: &str) -> Result<bool, String> {
    let db = notmuch_db::open_ro().map_err(|e| e.to_string())?;
    let Some(msg) = db
        .find_message(message_id)
        .map_err(|e| format!("notmuch find_message: {e}"))?
    else {
        return Ok(false);
    };
    Ok(msg.tags().any(|t| t == "draft"))
}

fn read_message_file(message_id: &str) -> Result<Vec<u8>, String> {
    let db = notmuch_db::open_ro().map_err(|e| e.to_string())?;
    let msg = db
        .find_message(message_id)
        .map_err(|e| format!("notmuch find_message: {e}"))?
        .ok_or_else(|| format!("message not found: {message_id}"))?;
    let path = notmuch_db::message_path(&msg)
        .ok_or_else(|| format!("the file name of {message_id} is not valid UTF-8"))?;
    fs::read(&path).map_err(|e| format!("could not read {}: {e}", path.display()))
}

/// The message for quoting its text and carrying its attachments: files
/// written into its text are attachments too (`uuencode.rs`), numbered as in
/// the thread view.
fn read_message_parts(message_id: &str) -> Result<Vec<u8>, String> {
    let raw = read_message_file(message_id)?;
    Ok(crate::mail::uuencode::to_attachments(&raw).unwrap_or(raw))
}

fn extract_plain_text(msg: &MpMessage<'_>) -> String {
    if let Some(txt) = msg.body_text(0) {
        return txt.replace("\r\n", "\n");
    }
    if let Some(html) = msg.body_html(0) {
        return strip_html_to_text(&html);
    }
    String::new()
}

fn strip_html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut in_tag = false;
    let mut tag_buf = String::new();
    for ch in html.chars() {
        if ch == '<' {
            in_tag = true;
            tag_buf.clear();
        } else if ch == '>' && in_tag {
            in_tag = false;
            let t = tag_buf
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_start_matches('/')
                .to_ascii_lowercase();
            if matches!(
                t.as_str(),
                "br" | "p" | "div" | "li" | "tr" | "h1" | "h2" | "h3"
            ) {
                out.push('\n');
            }
        } else if in_tag {
            tag_buf.push(ch);
        } else {
            out.push(ch);
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
}

fn format_address(addr: Option<AddressList<'_>>) -> String {
    let Some(addr) = addr else {
        return String::new();
    };
    let mut items = Vec::new();
    for a in addr.mailboxes() {
        let Some(email) = a.address() else {
            continue;
        };
        let name = a.name().map(str::trim).filter(|n| !n.is_empty());
        match (name, email.parse()) {
            (Some(n), Ok(e)) => items.push(Mailbox::new(Some(n.to_string()), e).to_string()),
            (Some(n), Err(_)) => items.push(format!("{n} <{email}>")),
            (None, _) => items.push(email.to_string()),
        }
    }
    items.join(", ")
}

fn raw_header_text(msg: &MpMessage<'_>, name: &str) -> Option<String> {
    msg.headers().iter().find_map(|h| {
        if !h.name().as_str().eq_ignore_ascii_case(name) {
            return None;
        }
        match h.value() {
            MpHeaderValue::Text(s) => Some(s.to_string()),
            MpHeaderValue::TextList(list) => Some(list.iter().collect::<Vec<_>>().join(" ")),
            _ => None,
        }
    })
}

fn header_id_list(msg: &MpMessage<'_>, name: &str) -> Option<String> {
    let s = raw_header_text(msg, name)?;
    let parts: Vec<String> = s
        .split_whitespace()
        .map(|tok| {
            let clean = tok.trim_matches(['<', '>']);
            format!("<{clean}>")
        })
        .filter(|tok| tok.len() > 2)
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" "))
    }
}

fn addressing_headers(msg: &MpMessage<'_>) -> String {
    const ADDRESSED: [&str; 8] = [
        "To",
        "Cc",
        "Delivered-To",
        "X-Original-To",
        "Envelope-To",
        "Resent-To",
        "Resent-Cc",
        "From",
    ];
    let mut hay = String::new();
    for h in msg.headers() {
        if ADDRESSED
            .iter()
            .any(|n| h.raw_name().eq_ignore_ascii_case(n))
        {
            hay.push_str(&String::from_utf8_lossy(h.raw_value()).to_ascii_lowercase());
            hay.push('\n');
        }
    }
    hay
}

/// Choose the best `From` identity for a reply or forward.
///
/// Mirrors `notmuch-tauri`'s `choose_from`:
/// - Only considers configured user `ids` whose address actually appears in the
///   message's addressing headers.
/// - Keeps `suggested` if it matches one of those addressed identities, or when
///   there is only a single configured identity.
/// - Otherwise picks the first addressed identity.
/// - If none of your identities were addressed and you have multiple accounts,
///   returns `""` so you explicitly choose which account to send from.
pub fn choose_from(suggested: &str, headers_hay: &str, ids: &[String]) -> String {
    let hay = headers_hay.to_ascii_lowercase();
    let email_of = |s: &str| -> String {
        s.trim()
            .parse::<Mailbox>()
            .map(|m| m.email.to_string().to_ascii_lowercase())
            .unwrap_or_default()
    };
    let named: Vec<&String> = ids
        .iter()
        .filter(|id| {
            let addr = email_of(id);
            !addr.is_empty() && mentions(&hay, &addr)
        })
        .collect();
    let s = email_of(suggested);
    if (!s.is_empty() && named.iter().any(|id| email_of(id) == s))
        || (named.is_empty() && ids.len() <= 1)
    {
        suggested.to_string()
    } else if let Some(first) = named.first() {
        (*first).clone()
    } else {
        String::new()
    }
}

/// True when `addr` appears in `hay` (both lowercased) with email-safe boundaries.
fn mentions(hay: &str, addr: &str) -> bool {
    if addr.is_empty() {
        return false;
    }
    let part = |c: char| c.is_alphanumeric() || ".-_+@".contains(c);
    hay.match_indices(addr).any(|(idx, _)| {
        !hay[..idx].chars().next_back().is_some_and(part)
            && !hay[idx + addr.len()..].chars().next().is_some_and(part)
    })
}

pub fn re_subject(subject: &str) -> String {
    let s = subject.trim();
    if s.as_bytes()
        .get(..3)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"re:"))
    {
        s.to_string()
    } else if s.is_empty() {
        "Re:".to_string()
    } else {
        format!("Re: {s}")
    }
}

pub fn fwd_subject(subject: &str) -> String {
    let s = subject.trim();
    if s.as_bytes()
        .get(..4)
        .is_some_and(|b| b.eq_ignore_ascii_case(b"fwd:"))
        || s.as_bytes()
            .get(..3)
            .is_some_and(|b| b.eq_ignore_ascii_case(b"fw:"))
    {
        s.to_string()
    } else if s.is_empty() {
        "Fwd:".to_string()
    } else {
        format!("Fwd: {s}")
    }
}

pub fn eml_name(subject: &str) -> String {
    let clean: String = subject
        .trim()
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .take(80)
        .collect();
    let stem = clean.trim_matches([' ', '.']);
    if stem.is_empty() {
        "message.eml".to_string()
    } else if stem.to_ascii_lowercase().ends_with(".eml") {
        stem.to_string()
    } else {
        format!("{stem}.eml")
    }
}

/// Prefix every line with `> ` (`>` alone on empty lines and existing quotes).
pub fn quote(text: &str) -> String {
    let text = text.trim_end();
    let mut out = String::with_capacity(text.len() + text.len() / 16);
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        out.push('>');
        if !line.is_empty() && !line.starts_with('>') {
            out.push(' ');
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn non_empty(s: String) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

type FilePart = (String, String, Vec<u8>);

fn load_attachments(d: &Draft) -> Result<Vec<FilePart>, String> {
    let mut all = load_carried(d)?;
    for m in &d.messages {
        let bytes = read_message_file(&m.id).map_err(|e| format!("attaching {}: {e}", m.name))?;
        all.push((m.name.clone(), m.mime.clone(), bytes));
    }
    for f in &d.files {
        let bytes = fs::read(&f.path).map_err(|e| format!("attaching {}: {e}", f.path))?;
        all.push((f.name.clone(), f.mime.clone(), bytes));
    }
    Ok(all)
}

fn load_carried(d: &Draft) -> Result<Vec<FilePart>, String> {
    if d.attachments.is_empty() {
        return Ok(Vec::new());
    }
    let from = d
        .attachments_from
        .as_deref()
        .ok_or("attachments without a source message")?;
    let raw = read_message_parts(from).map_err(|e| format!("attachments: {e}"))?;
    let msg = crate::mail::message::parse_message(&raw)
        .ok_or("attachments: could not parse original message")?;
    let parts: Vec<_> = attachment_parts(&msg).collect();
    d.attachments
        .iter()
        .map(|a| {
            let p = parts
                .get(a.index)
                .ok_or_else(|| format!("attachment {} is gone from the original", a.name))?;
            Ok((a.name.clone(), part_mime(p), p.decoded().into_owned()))
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Variant {
    Outgoing,
    Sent,
    Draft,
}

#[derive(Clone)]
struct ForwardOf(String);

impl Header for ForwardOf {
    fn name() -> HeaderName {
        HeaderName::new_from_ascii_str("X-Taurid-Forward-Of")
    }
    fn parse(s: &str) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(Self(s.trim().trim_matches(['<', '>']).to_string()))
    }
    fn display(&self) -> HeaderValue {
        HeaderValue::new(Self::name(), format!("<{}>", self.0))
    }
}

fn build(
    d: &Draft,
    from: &Mailbox,
    id: &str,
    date: SystemTime,
    copy: Variant,
    files: &[FilePart],
) -> Result<Message, String> {
    let list = |field: &str, v: &str| -> Result<Vec<Mailbox>, String> {
        let v = v.trim().trim_end_matches(',');
        if v.is_empty() {
            return Ok(Vec::new());
        }
        v.parse::<Mailboxes>()
            .map(|m| m.into_iter().collect())
            .map_err(|e| format!("{field}: {e}"))
    };
    let mut b: MessageBuilder = Message::builder()
        .from(from.clone())
        .subject(d.subject.trim())
        .message_id(Some(id.to_string()))
        .date(date)
        .user_agent("bolide".into());
    for m in list("To", &d.to)? {
        b = b.to(m);
    }
    for m in list("Cc", &d.cc)? {
        b = b.cc(m);
    }
    for m in list("Bcc", &d.bcc)? {
        b = b.bcc(m);
    }
    if let Some(r) = d.in_reply_to.as_deref().filter(|s| !s.is_empty()) {
        b = b.in_reply_to(r.to_string());
    }
    if let Some(r) = d.references.as_deref().filter(|s| !s.is_empty()) {
        b = b.references(r.to_string());
    }
    if copy != Variant::Outgoing {
        b = b.keep_bcc();
    }
    if copy == Variant::Draft
        && let Some(f) = d
            .forward_of
            .as_deref()
            .filter(|f| !f.is_empty() && f.is_ascii() && !f.contains(['\r', '\n']))
    {
        b = b.header(ForwardOf(f.to_string()));
    }
    let text = SinglePart::plain(d.body.replace("\r\n", "\n"));
    let built = if files.is_empty() {
        b.singlepart(text)
    } else {
        let octets = || ContentType::parse("application/octet-stream").unwrap();
        let mut mixed = MultiPart::mixed().singlepart(text);
        for (name, mime, bytes) in files {
            let ct = ContentType::parse(mime).unwrap_or_else(|_| octets());
            let part = if mime.eq_ignore_ascii_case("message/rfc822") {
                Attachment::new(name.clone()).body(message_body(bytes), ct)
            } else {
                Attachment::new(name.clone()).body(bytes.clone(), ct)
            };
            mixed = mixed.singlepart(part);
        }
        b.multipart(mixed)
    };
    built.map_err(|e| format!("could not build the message: {e}"))
}

fn message_body(bytes: &[u8]) -> Body {
    let mut crlf = Vec::with_capacity(bytes.len() + bytes.len() / 40);
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'\n' && (i == 0 || bytes[i - 1] != b'\r') {
            crlf.push(b'\r');
        } else if b == b'\r' && bytes.get(i + 1) != Some(&b'\n') {
            continue;
        }
        crlf.push(b);
    }
    if !crlf.ends_with(b"\r\n") {
        crlf.extend_from_slice(b"\r\n");
    }
    let fits = !crlf.contains(&0) && crlf.split(|&b| b == b'\n').all(|l| l.len() <= 999);
    if !fits {
        return Body::new_with_encoding(bytes.to_vec(), ContentTransferEncoding::Base64)
            .expect("base64 accepts any bytes");
    }
    let enc = if crlf.is_ascii() {
        ContentTransferEncoding::SevenBit
    } else {
        ContentTransferEncoding::EightBit
    };
    Body::dangerous_pre_encoded(crlf, enc)
}

fn insert(folder: &str, tags: &[&str], msg: &Message) -> Result<(), String> {
    let mut args = vec![
        "insert".to_string(),
        format!("--folder={folder}"),
        "--create-folder".to_string(),
    ];
    args.extend(tags.iter().map(|t| (*t).to_string()));
    pipe("notmuch", &args, &lf(&msg.formatted()))
}

pub fn folder_for(
    per_address: &BTreeMap<String, String>,
    default: Option<&String>,
    address: &str,
) -> Option<String> {
    let f = per_address.get(&address.to_ascii_lowercase()).or(default)?;
    Some(f.clone()).filter(|f| !f.is_empty())
}

fn message_id(domain: &str) -> String {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!(
        "<{:x}.{:x}.{:x}.{n}@{domain}>",
        t.as_secs(),
        t.subsec_nanos(),
        std::process::id()
    )
}

fn lf(msg: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(msg.len());
    let mut i = 0;
    while i < msg.len() {
        if msg[i] == b'\r' && msg.get(i + 1) == Some(&b'\n') {
            i += 1;
            continue;
        }
        out.push(msg[i]);
        i += 1;
    }
    out
}

fn pipe(program: &str, args: &[String], input: &[u8]) -> Result<(), String> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not run {program}: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let (out, wrote) = std::thread::scope(|s| {
        let writer = s.spawn(move || stdin.write_all(input));
        let out = child.wait_with_output();
        (out, writer.join())
    });
    let out = out.map_err(|e| e.to_string())?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            format!("{program} exited with {}", out.status)
        } else {
            err
        });
    }
    match wrote {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(format!("{program} didn't read the whole message: {e}")),
        Err(_) => Err(format!("writing to {program} failed")),
    }
}

// ---------------------------------------------------------------------------
// Signature helpers (exact match with notmuch-tauri/src/signature.ts)
// ---------------------------------------------------------------------------

/// Extract the lowercased bare email address from `"Name <addr>"` or `"addr"`.
pub fn address_of(from: &str) -> String {
    let trimmed = from.trim();
    if let (Some(lt), Some(gt)) = (trimmed.rfind('<'), trimmed.rfind('>'))
        && lt < gt
        && trimmed[gt + 1..].trim().is_empty()
    {
        let inner = &trimmed[lt + 1..gt];
        if !inner.contains('<') && !inner.contains('>') {
            return inner.trim().to_ascii_lowercase();
        }
    }
    trimmed.to_ascii_lowercase()
}

/// Resolve the configured signature text for `from` (`""` = none).
pub fn signature_for(from: &str, config: &ComposeConfig) -> String {
    let addr = address_of(from);
    if let Some(s) = config.signatures.get(&addr) {
        return s.clone();
    }
    config.signature.clone().unwrap_or_default()
}

/// Format a raw signature as a `-- \n<sig>` block (`""` if empty).
pub fn signature_block(text: &str) -> String {
    let t = text.trim_start_matches('\n').trim_end();
    if t.is_empty() {
        return String::new();
    }
    if let Some(rest) = t.strip_prefix("--\n") {
        format!("-- \n{rest}")
    } else if t.starts_with("-- \n") {
        t.to_string()
    } else {
        format!("-- \n{t}")
    }
}

/// What follows the signature in a freshly generated reply or forward draft.
pub fn quoted_part(body: &str) -> String {
    body.trim_start_matches('\n').to_string()
}

/// Insert `block` into a freshly created draft body above any quoted/forwarded tail.
pub fn add_signature(body: &str, block: &str) -> String {
    if block.is_empty() {
        return body.to_string();
    }
    let rest = quoted_part(body);
    if rest.is_empty() {
        format!("\n\n{block}\n")
    } else {
        format!("\n\n{block}\n\n{rest}")
    }
}

/// Insert `block` into `body` above `tail` (if non-empty and still present),
/// else above a detected forwarded-message or quoted-reply block, else at the end.
pub fn insert_signature(body: &str, block: &str, tail: &str) -> Option<String> {
    let anchor = if !tail.is_empty() {
        body.rfind(tail)
            .or_else(|| detect_quote_or_forward_start(body))
    } else {
        detect_quote_or_forward_start(body)
    };
    if let Some(at) = anchor {
        let head = body[..at].trim_end_matches('\n');
        return Some(format!("{head}\n\n{block}\n\n{}", &body[at..]));
    }
    if !tail.is_empty() {
        return None;
    }
    Some(format!("{}\n\n{block}\n", body.trim_end()))
}

/// Find the byte offset of a forwarded-message block or quoted-reply block in `body`
/// (used when `tail` wasn't recorded, e.g. recovered/draft messages, or was edited).
fn detect_quote_or_forward_start(body: &str) -> Option<usize> {
    const FWD_MARKER: &str = "---------- Forwarded message ----------";
    if let Some(at) = body.find(FWD_MARKER)
        && (at == 0 || body.as_bytes()[at - 1] == b'\n')
    {
        return Some(at);
    }
    // Look for an attribution line (`... wrote:`) immediately followed by a `>` quote line.
    let mut offset = 0usize;
    let lines: Vec<&str> = body.split('\n').collect();
    for i in 0..lines.len() {
        let line = lines[i];
        if line.trim_end().ends_with("wrote:")
            && lines.get(i + 1).is_some_and(|next| next.starts_with('>'))
        {
            return Some(offset);
        }
        offset += line.len() + 1;
    }
    None
}

/// Swap an untouched `old` signature block for `next` (`""` removes it).
/// Returns `None` if `old` was edited or `tail` is gone.
pub fn swap_signature(body: &str, old: &str, next: &str, tail: &str) -> Option<String> {
    if old == next {
        return Some(body.to_string());
    }
    if old.is_empty() {
        return insert_signature(body, next, tail);
    }
    let needle = format!("\n{old}\n");
    let padded = format!("{body}\n");
    let at = padded.find(&needle)?;
    let end = (at + needle.len()).min(body.len());
    if next.is_empty() {
        Some(format!("{}\n{}", &body[..at], &body[end..]))
    } else {
        Some(format!("{}{next}\n{}", &body[..at + 1], &body[end..]))
    }
}

/// Return true if `block` is currently present in `body`.
pub fn signature_present(body: &str, block: &str) -> bool {
    !block.is_empty() && format!("{body}\n").contains(&format!("\n{block}\n"))
}

/// Collect all non-empty comma-separated recipients across To, Cc, and Bcc.
pub fn recipient_list(d: &Draft) -> Vec<String> {
    [d.to.as_str(), d.cc.as_str(), d.bcc.as_str()]
        .into_iter()
        .flat_map(|f| f.split(','))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mail_parser::MessageParser;

    fn sample_draft() -> Draft {
        Draft {
            from: "Me <me@example.invalid>".into(),
            to: "Alice <alice@example.invalid>, bob@example.invalid".into(),
            cc: String::new(),
            bcc: "Secret <s@example.invalid>".into(),
            subject: "Здравей".into(),
            body: "Hi,\n\nłódź\n".into(),
            in_reply_to: Some("<a@x>".into()),
            references: Some("<z@x> <a@x>".into()),
            ..Draft::default()
        }
    }

    #[::core::prelude::v1::test]
    fn from_is_left_empty_when_no_identity_was_addressed() {
        let ids = vec![
            "Me <me@home.example>".to_string(),
            "Me <me@work.example>".to_string(),
        ];
        let hay = "team@work.example\nme@home.example.invalid\n";
        assert_eq!(choose_from("Me <me@home.example>", hay, &ids), "");
        let hay = "team@work.example, me@work.example\n";
        assert_eq!(
            choose_from("Me <me@work.example>", hay, &ids),
            "Me <me@work.example>"
        );
        assert_eq!(
            choose_from("Me <me@home.example>", hay, &ids),
            "Me <me@work.example>"
        );
        assert_eq!(
            choose_from("Me <me@home.example>", "team@work.example", &ids[..1]),
            "Me <me@home.example>"
        );
        assert!(mentions("<me@work.example>", "me@work.example"));
        assert!(!mentions("xme@work.example", "me@work.example"));
    }

    #[::core::prelude::v1::test]
    fn bcc_only_in_sent_copy_and_forward_of_only_in_draft() {
        let mut d = sample_draft();
        d.forward_of = Some("orig@example.invalid".into());
        let from: Mailbox = d.from.parse().unwrap();
        let id = message_id("example.invalid");

        let out = build(&d, &from, &id, SystemTime::now(), Variant::Outgoing, &[]).unwrap();
        let out_str = String::from_utf8(lf(&out.formatted())).unwrap();
        assert!(!out_str.contains("Bcc:"), "{out_str}");
        assert!(!out_str.contains("X-Taurid-Forward-Of"));
        assert!(!out_str.contains('\r'));
        let env_to: Vec<String> = out.envelope().to().iter().map(|a| a.to_string()).collect();
        assert_eq!(env_to.len(), 3);
        assert!(env_to.contains(&"s@example.invalid".to_string()));

        let sent = String::from_utf8(
            build(&d, &from, &id, SystemTime::now(), Variant::Sent, &[])
                .unwrap()
                .formatted(),
        )
        .unwrap();
        assert!(sent.contains("Bcc:"));
        assert!(!sent.contains("X-Taurid-Forward-Of"));

        let draft_raw = String::from_utf8(
            build(&d, &from, &id, SystemTime::now(), Variant::Draft, &[])
                .unwrap()
                .formatted(),
        )
        .unwrap();
        assert!(draft_raw.contains("X-Taurid-Forward-Of: <orig@example.invalid>"));
    }

    #[::core::prelude::v1::test]
    fn attachments_and_rfc822_roundtrip() {
        let d = sample_draft();
        let from: Mailbox = d.from.parse().unwrap();
        let inner =
            "From: a@b\nSubject: Inner ü\nContent-Type: text/plain; charset=utf-8\n\nHello łódź\n";
        let files = vec![
            (
                "отчет.pdf".to_string(),
                "application/pdf".to_string(),
                b"%PDF-1.4 fake".to_vec(),
            ),
            (
                eml_name("Inner/ü?"),
                "message/rfc822".to_string(),
                inner.as_bytes().to_vec(),
            ),
        ];
        let raw = build(
            &d,
            &from,
            "<x@y>",
            SystemTime::now(),
            Variant::Draft,
            &files,
        )
        .unwrap()
        .formatted();
        let m = MessageParser::default().parse(&raw).unwrap();
        let parts: Vec<_> = attachment_parts(&m).collect();
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0].attachment_name(), Some("отчет.pdf"));
        assert_eq!(part_mime(&parts[0]), "application/pdf");
        assert_eq!(parts[1].attachment_name(), Some("Inner_ü_.eml"));
        assert_eq!(part_mime(&parts[1]), "message/rfc822");
    }

    #[::core::prelude::v1::test]
    fn quoting_subjects_and_signatures() {
        assert_eq!(quote("a\n\n> b\nc\n\n"), "> a\n>\n>> b\n> c\n");
        assert_eq!(re_subject("Hello"), "Re: Hello");
        assert_eq!(re_subject("RE: Hello"), "RE: Hello");
        assert_eq!(re_subject("🎄 Party"), "Re: 🎄 Party");
        assert_eq!(re_subject("Здравей"), "Re: Здравей");
        assert_eq!(fwd_subject("Hello"), "Fwd: Hello");
        assert_eq!(fwd_subject("FW: Hello"), "FW: Hello");
        assert_eq!(fwd_subject("🎄 Party"), "Fwd: 🎄 Party");
        assert_eq!(fwd_subject("Здравей"), "Fwd: Здравей");

        assert_eq!(address_of("Alex <Alex@Example.COM>"), "alex@example.com");
        let block = signature_block("Best,\nAlex\n");
        assert_eq!(block, "-- \nBest,\nAlex");
        let reply_body = "\n\nOn Mon, Alice wrote:\n> hi\n";
        let tail = quoted_part(reply_body);
        let with_sig = add_signature(reply_body, &block);
        assert!(signature_present(&with_sig, &block));
        let swapped = swap_signature(&with_sig, &block, "-- \nWork", &tail).unwrap();
        assert!(swapped.contains("-- \nWork"));
        assert!(swapped.contains("On Mon, Alice wrote:"));
        let removed = swap_signature(&swapped, "-- \nWork", "", &tail).unwrap();
        assert!(!removed.contains("-- \nWork"));
        assert!(removed.contains("On Mon, Alice wrote:"));

        // Recovered / reopened forward (empty tail): signature still goes ABOVE forwarded message.
        let fwd_body = "\n\n---------- Forwarded message ----------\nFrom: a@b\n\nBody text";
        let with_fwd_sig = insert_signature(fwd_body, &block, "").unwrap();
        assert!(
            with_fwd_sig.find("-- \nBest,\nAlex").unwrap()
                < with_fwd_sig
                    .find("---------- Forwarded message ----------")
                    .unwrap(),
            "signature should appear above forwarded block: {with_fwd_sig:?}"
        );

        // Recovered / reopened reply (empty tail): signature goes ABOVE attribution + quote.
        let rec_reply = "Hello!\n\nOn Mon, Alice wrote:\n> hi\n";
        let with_rec_sig = insert_signature(rec_reply, &block, "").unwrap();
        assert!(
            with_rec_sig.find("-- \nBest,\nAlex").unwrap()
                < with_rec_sig.find("On Mon, Alice wrote:").unwrap(),
            "signature should appear above quote: {with_rec_sig:?}"
        );
    }

    #[::core::prelude::v1::test]
    fn folder_for_respects_empty_override() {
        let mut map = BTreeMap::new();
        map.insert("g@gmail.com".into(), String::new());
        map.insert("w@work.com".into(), "work/Sent".into());
        let def = Some("Sent".to_string());
        assert_eq!(
            folder_for(&map, def.as_ref(), "a@x").as_deref(),
            Some("Sent")
        );
        assert_eq!(folder_for(&map, def.as_ref(), "G@gmail.com"), None);
        assert_eq!(
            folder_for(&map, def.as_ref(), "w@work.com").as_deref(),
            Some("work/Sent")
        );
    }

    #[::core::prelude::v1::test]
    fn pipe_reports_early_exit_without_deadlock() {
        let big = vec![b'x'; 1 << 20];
        let e = pipe("sh", &["-c".into(), "echo nope >&2; exit 3".into()], &big).unwrap_err();
        assert_eq!(e, "nope");
        pipe(
            "sh",
            &[
                "-c".into(),
                "head -c 300000 /dev/zero >&2; cat >/dev/null".into(),
            ],
            &big,
        )
        .unwrap();
    }

    #[test]
    fn mailto_links_fill_the_draft() {
        let d = parse_mailto("mailto:a.b@x.bg");
        assert_eq!((d.to.as_str(), d.subject.as_str()), ("a.b@x.bg", ""));
        let d = parse_mailto(
            "MAILTO:a+tag@x.bg,%22Doe%2C%20Jo%22%20%3Cjo@x.bg%3E?cc=c@x.bg&Subject=Re%3A%20%D0%90%D0%B7%20100%25&\
             body=Hi%0D%0Athere+you&amp;bcc=d@x.bg&to=e@x.bg",
        );
        assert_eq!(d.to, "a+tag@x.bg, \"Doe, Jo\" <jo@x.bg>, e@x.bg");
        assert_eq!((d.cc.as_str(), d.bcc.as_str()), ("c@x.bg", "d@x.bg"));
        assert_eq!(d.subject, "Re: Аз 100%");
        assert_eq!(d.body, "Hi\nthere+you");
        assert_eq!(parse_mailto("mailto:?subject=x").to, "");
    }

    #[test]
    fn mailto_links_cannot_attach_files_or_add_headers() {
        let d = parse_mailto(
            "mailto:a@x.bg?attach=/etc/passwd&attachment=/etc/passwd&from=boss@x.bg&\
             subject=x%0D%0ABcc:%20evil@y.bg&in-reply-to=%3Cz@y%3E",
        );
        assert_eq!(
            d,
            Draft {
                to: "a@x.bg".into(),
                subject: "x  Bcc: evil@y.bg".into(),
                ..Draft::default()
            }
        );
    }
}
