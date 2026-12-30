//! Email attachment helpers: filename sanitization, human-readable MIME kinds,
//! Lucide icon mapping, risky-file detection (extension + MIME + magic-byte
//! sniffing), atomic unique saves, and private temp-dir management.

use crate::mail::message::attachment_parts;
use crate::mail::notmuch_db::ThreadDetail;
use anyhow::{Context, Result, anyhow, bail};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Metadata for a single downloadable/openable MIME attachment in a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttachmentMeta {
    /// Zero-based position in `crate::mail::message::attachment_parts`.
    pub index: usize,
    /// Sanitized display & default filename.
    pub name: String,
    /// Lowercased `type/subtype` MIME string.
    pub mime: String,
    /// Decoded payload size in bytes.
    pub size: usize,
}

/// Result of preparing an attachment to be handed to the system opener.
#[derive(Clone, Debug)]
pub enum OpenOutcome {
    /// Written to the private temp directory and safe (or confirmed) to open.
    Ready { name: String, path: PathBuf },
    /// Opening could execute code; caller must confirm before retrying with `confirmed = true`.
    Risky { name: String, reason: String },
}

/// Action requested for an attachment (or all attachments of a message).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentOp {
    /// In the lightbox (image attachments).
    Preview,
    /// An attached email opens in Bolide, anything else in its own program.
    Open,
    OpenWithSystem,
    Save,
    SaveAs,
    SaveAll,
}

/// Extract attachment metadata directly from a Maildir message file.
pub fn list_attachments_from_file(path: &Path) -> Result<Vec<AttachmentMeta>> {
    let raw = crate::mail::crypto::read_message(path)
        .with_context(|| format!("failed to read message file: {}", path.display()))?;
    let msg = crate::mail::message::parse_message(&raw)
        .ok_or_else(|| anyhow!("failed to parse RFC 5322 / MIME message"))?;
    Ok(crate::mail::message::extract_attachments(&msg))
}

/// Decode attachment `index` of a Maildir message file: `(safe_name, mime, bytes)`.
pub fn load_attachment_bytes(path: &Path, index: usize) -> Result<(String, String, Vec<u8>)> {
    let raw = crate::mail::crypto::read_message(path)
        .with_context(|| format!("failed to read message file: {}", path.display()))?;
    let msg = crate::mail::message::parse_message(&raw)
        .ok_or_else(|| anyhow!("failed to parse RFC 5322 / MIME message"))?;
    let part = attachment_parts(&msg)
        .nth(index)
        .ok_or_else(|| anyhow!("no attachment #{index}"))?;
    let name = part_name(&part);
    let mime = crate::mail::message::part_mime(&part);
    let bytes = part.decoded().into_owned();
    Ok((name, mime, bytes))
}

/// Write an attachment into the private temp folder for opening, or return
/// `OpenOutcome::Risky` if it could execute code and `confirmed` is `false`.
pub fn prepare_open_attachment(
    message_path: &Path,
    index: usize,
    confirmed: bool,
) -> Result<OpenOutcome> {
    let (name, mime, bytes) = load_attachment_bytes(message_path, index)?;
    if !confirmed && let Some(reason) = risk_reason(&name, &mime, &bytes) {
        return Ok(OpenOutcome::Risky { name, reason });
    }
    let dir = temp_dir()?;
    let dest = write_unique(&dir, &name, &bytes, true)?;
    Ok(OpenOutcome::Ready { name, path: dest })
}

/// Whether an attachment, by its [`part_name`], is an email. Those sent as
/// emails always have such a name; some come as plain `.eml` files.
pub fn is_email(name: &str) -> bool {
    Path::new(name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("eml"))
}

/// Attachment `index` of a message, an email itself, as a thread to show, with
/// the subject of the message it is attached to. A copy of it goes into the
/// private temp folder, where its own attachments are read from.
pub fn attached_email(message_path: &Path, index: usize) -> Result<(ThreadDetail, String)> {
    let raw = crate::mail::crypto::read_message(message_path)
        .with_context(|| format!("failed to read message file: {}", message_path.display()))?;
    let msg = crate::mail::message::parse_message(&raw)
        .ok_or_else(|| anyhow!("failed to parse RFC 5322 / MIME message"))?;
    let part = attachment_parts(&msg)
        .nth(index)
        .ok_or_else(|| anyhow!("no attachment #{index}"))?;
    let file = write_unique(&temp_dir()?, &part_name(&part), &part.decoded(), true)?;
    let outer = msg.subject().unwrap_or("(No subject)").trim().to_string();
    Ok((crate::mail::message::attached_thread(&file)?, outer))
}

/// Save one attachment into `save_dir` without overwriting existing files.
pub fn save_attachment(message_path: &Path, index: usize, save_dir: &Path) -> Result<PathBuf> {
    let (name, _, bytes) = load_attachment_bytes(message_path, index)?;
    fs::create_dir_all(save_dir)
        .with_context(|| format!("failed to create save directory: {}", save_dir.display()))?;
    write_unique(save_dir, &name, &bytes, false)
}

/// Save every attachment of a message into `save_dir` without overwriting.
pub fn save_all_attachments(message_path: &Path, save_dir: &Path) -> Result<Vec<PathBuf>> {
    let raw = crate::mail::crypto::read_message(message_path)
        .with_context(|| format!("failed to read message file: {}", message_path.display()))?;
    let msg = crate::mail::message::parse_message(&raw)
        .ok_or_else(|| anyhow!("failed to parse RFC 5322 / MIME message"))?;
    fs::create_dir_all(save_dir)
        .with_context(|| format!("failed to create save directory: {}", save_dir.display()))?;
    let mut written = Vec::new();
    for part in attachment_parts(&msg) {
        let name = part_name(&part);
        let path = write_unique(save_dir, &name, part.decoded().as_ref(), false)?;
        written.push(path);
    }
    Ok(written)
}

/// Resolve `[attachments] save-dir` (expanding `~/`), defaulting to `~/Downloads`.
pub fn resolve_save_dir(save_dir: Option<&str>) -> Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("HOME environment variable is not set"))?;
    let dir = match save_dir {
        Some(raw) if !raw.trim().is_empty() => expand_home(raw.trim(), &home),
        _ => home.join("Downloads"),
    };
    Ok(dir)
}

fn expand_home(path: &str, home: &Path) -> PathBuf {
    if path == "~" {
        home.to_path_buf()
    } else if let Some(rest) = path.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(path)
    }
}

fn temp_base() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        Some(r) => PathBuf::from(r).join("bolide").join("attachments"),
        None => {
            let user = std::env::var("USER").unwrap_or_else(|_| "user".into());
            std::env::temp_dir()
                .join(format!("bolide-{user}"))
                .join("attachments")
        }
    }
}

/// This process's private `0700` folder for opened attachments; a later start
/// removes it, see [`clean_temp`].
fn temp_dir() -> Result<PathBuf> {
    let dir = temp_base().join(std::process::id().to_string());
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(&dir)
        .with_context(|| format!("failed to create temp folder: {}", dir.display()))?;
    Ok(dir)
}

/// A copy of a message's file in the private temp folder, as
/// `message-<id>.txt`, for viewing its source.
pub fn write_message_source(message_path: &Path, message_id: &str) -> Result<PathBuf> {
    let bytes = fs::read(message_path)
        .with_context(|| format!("failed to read {}", message_path.display()))?;
    let stem: String = message_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "-_.@".contains(*c))
        .take(60)
        .collect();
    write_unique(
        &temp_dir()?,
        &safe_name(&format!("message-{stem}.txt")),
        &bytes,
        true,
    )
}

/// Remove attachments opened in earlier runs (cannot remove at exit since the
/// external viewer may still be reading them). Those of a Bolide that still
/// runs stay: its attached emails are read from there.
pub fn clean_temp() {
    clean_temp_in(&temp_base(), |pid| {
        pid != std::process::id() && Path::new("/proc").join(pid.to_string()).exists()
    });
}

fn clean_temp_in(base: &Path, runs: impl Fn(u32) -> bool) {
    for entry in fs::read_dir(base).into_iter().flatten().flatten() {
        let pid = entry.file_name().to_str().and_then(|n| n.parse().ok());
        if pid.is_some_and(&runs) {
            continue;
        }
        let path = entry.path();
        // Files directly in it are from older versions.
        let _ = match entry.file_type() {
            Ok(t) if t.is_dir() => fs::remove_dir_all(path),
            _ => fs::remove_file(path),
        };
    }
}

/// Atomically write `bytes` as `dir/name`, or `name (1).ext`, `name (2).ext`, …
/// if taken. Never overwrites existing files.
pub fn write_unique(dir: &Path, name: &str, bytes: &[u8], private: bool) -> Result<PathBuf> {
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for n in 0..1000 {
        let file = if n == 0 {
            name.to_string()
        } else {
            format!("{stem} ({n}){ext}")
        };
        let path = dir.join(file);
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, if private { 0o600 } else { 0o644 });
        match opts.open(&path) {
            Ok(mut f) => {
                write_all(&mut f, bytes, &path)?;
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(anyhow!("{}: {e}", path.display())),
        }
    }
    bail!("too many files named {name} in {}", dir.display())
}

fn write_all(f: &mut File, bytes: &[u8], path: &Path) -> Result<()> {
    f.write_all(bytes)
        .with_context(|| format!("failed to write {}", path.display()))
}

/// The file name of an attachment, safe to save under. An attached email
/// often has none, or its subject alone: it gets a `.eml` name, from its
/// subject if need be.
pub fn part_name(part: &mail_parser::MessagePart<'_>) -> String {
    let given = part.attachment_name().unwrap_or("").trim();
    if crate::mail::message::part_mime(part) != "message/rfc822" {
        return safe_name(given);
    }
    let subject = match part.kind() {
        mail_parser::PartKind::Message(email) if given.is_empty() => email.subject(),
        _ => None,
    };
    safe_name(&crate::mail::compose::eml_name(subject.unwrap_or(given)))
}

/// Sanitize an untrusted MIME filename so it stays inside the target folder:
/// no path separators, no control characters or `:`, no leading dot, non-empty,
/// and at most 200 UTF-8 bytes while preserving any extension.
pub fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let mut s: String = base
        .chars()
        .map(|c| if c.is_control() || c == ':' { '_' } else { c })
        .collect();
    s = s.trim().trim_start_matches('.').to_string();
    if s.is_empty() {
        return "attachment".into();
    }
    if s.len() > 200 {
        let (stem, ext) = match s.rfind('.') {
            Some(i) if s.len() - i <= 16 => (&s[..i], &s[i..]),
            _ => (s.as_str(), ""),
        };
        let mut cut = 200usize.saturating_sub(ext.len());
        while cut > 0 && !stem.is_char_boundary(cut) {
            cut -= 1;
        }
        s = format!("{}{ext}", &stem[..cut]);
    }
    s
}

/// Split a filename into `(stem, extension)` so UI labels can truncate the stem
/// with `…` while keeping the extension (including `.tar.gz` etc.) always visible.
pub fn split_name_ext(name: &str) -> (&str, &str) {
    let Some(last_dot) = name.rfind('.') else {
        return (name, "");
    };
    if last_dot == 0 || name.len() - last_dot > 16 {
        return (name, "");
    }
    // Keep common compound archive extensions together (e.g. `.tar.gz`).
    let before = &name[..last_dot];
    if let Some(prev_dot) = before.rfind('.') {
        let mid = &before[prev_dot + 1..];
        if prev_dot > 0 && mid.eq_ignore_ascii_case("tar") && name.len() - prev_dot <= 16 {
            return (&name[..prev_dot], &name[prev_dot..]);
        }
    }
    (&name[..last_dot], &name[last_dot..])
}

/// Human-readable file size (`842 B`, `14.2 KB`, `3.1 MB`, `1.2 GB`).
pub fn format_size(bytes: usize) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else {
        format!("{:.2} GB", b / GB)
    }
}

/// Lucide icon name for an attachment, chosen by MIME type then file extension.
pub fn attachment_icon(name: &str, mime: &str) -> &'static str {
    let mime_lc = mime.to_ascii_lowercase();
    let (ty, sub) = mime_lc.split_once('/').unwrap_or((mime_lc.as_str(), ""));
    if ty == "image" {
        return "image";
    }
    if ty == "video" {
        return "film";
    }
    if ty == "audio" {
        return "music";
    }
    if mime_lc == "message/rfc822" {
        return "mail";
    }
    if sub == "pdf" {
        return "file-text";
    }
    if sub == "calendar" {
        return "calendar";
    }
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "pdf" | "doc" | "docx" | "odt" | "rtf" | "txt" | "md" => "file-text",
        "zip" | "gz" | "tgz" | "xz" | "bz2" | "7z" | "rar" | "zst" | "tar" => "file-archive",
        "xls" | "xlsx" | "ods" | "csv" => "file-spreadsheet",
        "ppt" | "pptx" | "odp" => "presentation",
        "ics" => "calendar",
        "vcf" => "contact",
        "eml" => "mail",
        "json" | "xml" | "yaml" | "yml" | "toml" | "rs" | "py" | "js" | "ts" | "sh" | "c" | "h"
        | "cpp" | "go" | "java" | "html" | "htm" | "css" | "sql" | "patch" | "diff" => "file-code",
        _ if ty == "text" => "file-text",
        _ => "file",
    }
}

/// Human-readable attachment kind (`PDF`, `Word document`, `PNG image`, `DOCX file`, …).
pub fn attachment_kind(name: &str, mime: &str) -> String {
    let mime_lc = mime.to_ascii_lowercase();
    let known = match mime_lc.as_str() {
        "application/pdf" => Some("PDF"),
        "application/msword"
        | "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => {
            Some("Word document")
        }
        "application/vnd.ms-excel"
        | "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => {
            Some("Excel spreadsheet")
        }
        "application/vnd.ms-powerpoint"
        | "application/vnd.openxmlformats-officedocument.presentationml.presentation" => {
            Some("PowerPoint")
        }
        "application/vnd.oasis.opendocument.text" => Some("OpenDocument text"),
        "application/vnd.oasis.opendocument.spreadsheet" => Some("OpenDocument spreadsheet"),
        "application/vnd.oasis.opendocument.presentation" => Some("OpenDocument presentation"),
        "application/rtf" | "text/rtf" => Some("Rich text"),
        "text/plain" => Some("Text"),
        "text/csv" => Some("CSV"),
        "text/html" => Some("HTML"),
        "text/calendar" => Some("Calendar invite"),
        "text/vcard" | "text/x-vcard" => Some("Contact card"),
        "message/rfc822" => Some("Email message"),
        "application/zip" | "application/x-zip-compressed" => Some("ZIP archive"),
        "application/gzip" | "application/x-gzip" => Some("gzip archive"),
        "application/x-tar" => Some("tar archive"),
        "application/x-7z-compressed" => Some("7-Zip archive"),
        "application/vnd.rar" | "application/x-rar-compressed" => Some("RAR archive"),
        "application/json" => Some("JSON"),
        "application/xml" | "text/xml" => Some("XML"),
        "application/pgp-keys" => Some("PGP key"),
        _ => None,
    };
    if let Some(label) = known {
        return label.to_string();
    }

    if let Some((ty, sub)) = mime_lc.split_once('/')
        && matches!(ty, "image" | "video" | "audio")
    {
        let trimmed = sub
            .strip_prefix("x-")
            .or_else(|| sub.strip_prefix("vnd."))
            .unwrap_or(sub);
        let short = trimmed.split(['.', '+', ';']).next().unwrap_or("");
        if !short.is_empty() {
            return format!("{} {ty}", short.to_ascii_uppercase());
        }
    }

    if let Some((_, ext)) = name.rsplit_once('.')
        && !ext.is_empty()
        && ext.len() <= 8
        && ext.chars().all(|c| c.is_ascii_alphanumeric())
    {
        return format!("{} file", ext.to_ascii_uppercase());
    }

    if mime.is_empty() {
        "File".to_string()
    } else {
        mime.to_string()
    }
}

const RISKY_EXT: &[&str] = &[
    "sh", "bash", "zsh", "fish", "csh", "ksh", "command", "desktop", "run", "bin", "appimage",
    "exe", "com", "bat", "cmd", "msi", "scr", "ps1", "vbs", "vbe", "js", "jse", "wsf", "hta",
    "lnk", "jar", "py", "pl", "rb", "php", "deb", "rpm", "apk", "html", "htm", "xhtml", "shtml",
    "svg", "mht", "mhtml",
];

const RISKY_MIME: &[&str] = &[
    "application/x-executable",
    "application/x-sharedlib",
    "application/x-sh",
    "application/x-shellscript",
    "application/x-desktop",
    "application/x-msdownload",
    "application/x-msdos-program",
    "application/java-archive",
    "text/html",
    "image/svg+xml",
    "application/xhtml+xml",
    "application/x-python",
];

/// Return a warning reason if opening this file could execute code (via
/// extension, declared MIME type, or sniffed content bytes).
pub fn risk_reason(name: &str, mime: &str, bytes: &[u8]) -> Option<String> {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    if RISKY_EXT.contains(&ext.as_str()) {
        return Some(format!(".{ext} files can run code when opened"));
    }
    let mime_lc = mime.to_ascii_lowercase();
    if RISKY_MIME.contains(&mime_lc.as_str()) {
        return Some(format!("{mime_lc} can run code when opened"));
    }
    sniff_risky_content(bytes)
        .map(|what| format!("it looks like {what} inside, which can run code when opened"))
}

fn sniff_risky_content(bytes: &[u8]) -> Option<&'static str> {
    // Executable magic headers: ELF, Windows PE ("MZ"), Mach-O (32/64/fat).
    if bytes.starts_with(b"\x7fELF") {
        return Some("a Linux executable");
    }
    if bytes.len() >= 2 && bytes.starts_with(b"MZ") {
        return Some("a Windows executable");
    }
    if bytes.len() >= 4
        && matches!(
            &bytes[..4],
            [0xfe, 0xed, 0xfa, 0xce]
                | [0xce, 0xfa, 0xed, 0xfe]
                | [0xfe, 0xed, 0xfa, 0xcf]
                | [0xcf, 0xfa, 0xed, 0xfe]
                | [0xca, 0xfe, 0xba, 0xbe]
        )
    {
        return Some("an executable binary");
    }

    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(2048)]).to_ascii_lowercase();
    let head = head.trim_start_matches('\u{feff}').trim_start();
    if head.starts_with("#!") {
        Some("a script")
    } else if head
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .is_some_and(|l| l.starts_with("[desktop entry]"))
    {
        Some("a desktop launcher")
    } else if ["<!doctype html", "<html", "<script", "<head", "<body"]
        .iter()
        .any(|p| head.starts_with(p))
    {
        Some("a web page")
    } else if head.starts_with('<') && head.contains("<svg") {
        Some("an SVG image (it can hold scripts)")
    } else {
        None
    }
}

/// Thumbnail bounds in physical px: twice the 240 × 120 the thread view shows
/// them in, so they stay sharp on HiDPI screens.
pub const THUMB_MAX: (u32, u32) = (480, 240);
/// Bigger image attachments get a plain chip (decoding them costs too much).
const THUMB_MAX_BYTES: usize = 25 * 1024 * 1024;

/// An image attachment we draw a thumbnail of.
pub fn wants_thumbnail(att: &AttachmentMeta) -> bool {
    att.size > 0 && att.size <= THUMB_MAX_BYTES && is_raster_image(&att.mime, &att.name)
}

/// A common raster format, by MIME type or, for generic types, by extension.
pub fn is_raster_image(mime: &str, name: &str) -> bool {
    const MIMES: &[&str] = &[
        "image/png",
        "image/jpeg",
        "image/jpg",
        "image/pjpeg",
        "image/gif",
        "image/webp",
        "image/bmp",
        "image/x-ms-bmp",
    ];
    const EXTS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp"];
    let generic = matches!(
        mime,
        "application/octet-stream" | "binary/octet-stream" | ""
    );
    let by_ext = || {
        Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| EXTS.contains(&e.to_ascii_lowercase().as_str()))
    };
    MIMES.contains(&mime) || (generic && by_ext())
}

/// Thumbnails of attachments `indices` of a message (decrypted if it was),
/// as BGRA (what GPUI draws), each within `THUMB_MAX`. Images that don't
/// decode are left out. Blocking: run it off the UI thread.
pub fn thumbnails(path: &Path, indices: &[usize]) -> Vec<(usize, image::RgbaImage)> {
    let Ok(raw) = crate::mail::crypto::read_message(path) else {
        return Vec::new();
    };
    let Some(msg) = crate::mail::message::parse_message(&raw) else {
        return Vec::new();
    };
    attachment_parts(&msg)
        .enumerate()
        .filter(|(ix, _)| indices.contains(ix))
        .filter_map(|(ix, part)| Some((ix, thumbnail(&part.decoded())?)))
        .collect()
}

/// Inline images under the text are at most this big (physical px).
pub const INLINE_MAX: (u32, u32) = (1280, 960);

/// A message's inline images, in order.
#[derive(Default)]
pub struct InlineImages<T> {
    pub large: Vec<T>,
    /// Mostly logos and icons in signatures (see `is_small`).
    pub small: Vec<T>,
}

/// The images to show under a message's text (`inline_image_parts`), like
/// `thumbnails` but within `INLINE_MAX`.
pub fn inline_images(path: &Path) -> InlineImages<image::RgbaImage> {
    const MAX_EACH: usize = 20;
    let mut out = InlineImages::default();
    let Ok(raw) = crate::mail::crypto::read_message(path) else {
        return out;
    };
    let Some(msg) = crate::mail::message::parse_message(&raw) else {
        return out;
    };
    for part in crate::mail::message::inline_image_parts(&msg) {
        let bytes = part.decoded();
        let Some(size) = dimensions(&bytes).filter(|_| bytes.len() <= THUMB_MAX_BYTES) else {
            continue;
        };
        // Spacers and tracking pixels.
        if size.0.min(size.1) < 8 {
            continue;
        }
        let list = if is_small(bytes.len(), size) {
            &mut out.small
        } else {
            &mut out.large
        };
        if list.len() < MAX_EACH {
            list.extend(decode_fitted(&bytes, INLINE_MAX));
        }
    }
    out
}

/// Whether an inline image is a small file, or as low or narrow as the logos
/// and banners in signatures, which can be large files too.
fn is_small(bytes: usize, (w, h): (u32, u32)) -> bool {
    bytes < 20_000 || w.min(h) < 150
}

/// The size of an image in pixels, without decoding it.
fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    // Decoders may panic, see `decode_fitted`.
    std::panic::catch_unwind(|| {
        image::ImageReader::new(std::io::Cursor::new(bytes))
            .with_guessed_format()
            .ok()?
            .into_dimensions()
            .ok()
    })
    .ok()
    .flatten()
}

/// `bytes` decoded for the thumbnail: see `decode_fitted`.
pub fn thumbnail(bytes: &[u8]) -> Option<image::RgbaImage> {
    decode_fitted(bytes, THUMB_MAX)
}

/// The lightbox's copy is at most this big (physical px): a 4K screen's worth.
pub const PREVIEW_MAX: (u32, u32) = (3840, 3840);

/// Attachment `index` of a message, for the lightbox: see `decode_fitted`.
/// Blocking: run it off the UI thread.
pub fn preview(path: &Path, index: usize) -> Result<image::RgbaImage, String> {
    let (_, _, bytes) = load_attachment_bytes(path, index).map_err(|e| format!("{e:#}"))?;
    decode_fitted(&bytes, PREVIEW_MAX)
        .ok_or_else(|| "not an image this viewer can show".to_string())
}

/// `bytes` decoded, turned upright (EXIF orientation), shrunk to fit `max`
/// and converted to BGRA (what GPUI draws). `None` also when a decoder
/// panics on a broken file: the bytes come from mail, and a panic in a
/// background task brings down the app when its result is awaited.
fn decode_fitted(bytes: &[u8], max: (u32, u32)) -> Option<image::RgbaImage> {
    std::panic::catch_unwind(|| decode_fitted_unguarded(bytes, max))
        .ok()
        .flatten()
}

fn decode_fitted_unguarded(bytes: &[u8], max: (u32, u32)) -> Option<image::RgbaImage> {
    use image::{DynamicImage, ImageDecoder, ImageReader, Limits};
    let mut reader = ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    // A small file can still claim a huge canvas.
    limits.max_image_width = Some(20_000);
    limits.max_image_height = Some(20_000);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder.orientation().ok();
    let mut img = DynamicImage::from_decoder(decoder).ok()?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    let (w, h) = max;
    let small = if img.width() > w || img.height() > h {
        img.thumbnail(w, h)
    } else {
        img
    };
    let mut out = small.into_rgba8();
    for px in out.pixels_mut() {
        px.0.swap(0, 2);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn thumbnails_fit_the_bounds_and_come_out_bgra() {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(1200, 300, image::Rgba([255, 0, 0, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let t = thumbnail(&png).unwrap();
        assert_eq!(t.dimensions(), (480, 120), "aspect kept");
        assert_eq!(t.get_pixel(0, 0).0, [0, 0, 255, 255], "red, as BGRA");
        assert!(thumbnail(b"not an image").is_none());
    }

    #[::core::prelude::v1::test]
    fn small_images_are_told_by_file_size_and_shorter_side() {
        let mut png = Vec::new();
        image::RgbaImage::new(600, 94)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        assert_eq!(dimensions(&png), Some((600, 94)));
        assert_eq!(dimensions(b"not an image"), None);
        assert!(is_small(90_000, (600, 94)));
        assert!(is_small(5_000, (600, 400)));
        assert!(!is_small(20_000, (320, 150)));
    }

    #[::core::prelude::v1::test]
    fn only_common_raster_images_get_thumbnails() {
        let att = |name: &str, mime: &str| AttachmentMeta {
            index: 0,
            name: name.into(),
            mime: mime.into(),
            size: 1000,
        };
        assert!(wants_thumbnail(&att("a.jpg", "image/jpeg")));
        assert!(wants_thumbnail(&att(
            "IMG_1.JPG",
            "application/octet-stream"
        )));
        assert!(!wants_thumbnail(&att("a.svg", "image/svg+xml")));
        assert!(!wants_thumbnail(&att("a.heic", "image/heic")));
        assert!(!wants_thumbnail(&att("a.pdf", "application/pdf")));
        assert!(!wants_thumbnail(&AttachmentMeta {
            size: 0,
            ..att("a.png", "image/png")
        }));
    }

    #[::core::prelude::v1::test]
    fn names_stay_safe_inside_folder() {
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("C:\\x\\evil.pdf"), "evil.pdf");
        assert_eq!(safe_name(".bashrc"), "bashrc");
        assert_eq!(safe_name("a\nb:c.txt"), "a_b_c.txt");
        assert_eq!(safe_name(""), "attachment");
        assert_eq!(safe_name(".."), "attachment");
        assert_eq!(safe_name("отчет.pdf"), "отчет.pdf");
        let long = format!("{}.pdf", "я".repeat(150));
        let s = safe_name(&long);
        assert!(s.len() <= 200 && s.ends_with(".pdf"), "{s}");
    }

    #[::core::prelude::v1::test]
    fn risky_detection_covers_ext_mime_and_content() {
        assert!(risk_reason("install.sh", "application/octet-stream", b"").is_some());
        assert!(risk_reason("x.DESKTOP", "", b"").is_some());
        assert!(risk_reason("page", "text/html", b"").is_some());
        assert!(risk_reason("report.pdf", "application/pdf", b"%PDF-1.7").is_none());
        assert!(risk_reason("photo.jpg", "image/jpeg", b"\xff\xd8\xff\xe0").is_none());

        let html = b"\n  <!DOCTYPE html><html><script>x</script>";
        assert!(risk_reason("invoice", "application/octet-stream", html).is_some());
        assert!(risk_reason("notes", "text/plain", b"#!/bin/sh\nrm -rf ~").is_some());
        assert!(risk_reason("a", "", b"\x7fELF\x02\x01\x01").is_some());
        assert!(
            risk_reason(
                "logo",
                "image/png",
                b"<?xml version=\"1.0\"?><svg xmlns=\"x\"></svg>"
            )
            .is_some()
        );
        assert!(risk_reason("notes", "text/plain", b"Dear Bob, see <svg> tags").is_none());
        assert!(risk_reason("app", "", b"# generated\n\n[Desktop Entry]\nExec=sh -c x").is_some());
    }

    #[::core::prelude::v1::test]
    fn cleaning_keeps_the_files_of_a_running_bolide() {
        let base = std::env::temp_dir().join(format!("bolide-clean-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        for dir in ["11", "22"] {
            fs::create_dir_all(base.join(dir)).unwrap();
            fs::write(base.join(dir).join("a.eml"), b"x").unwrap();
        }
        fs::write(base.join("old.pdf"), b"x").unwrap();
        clean_temp_in(&base, |pid| pid == 22);
        assert!(!base.join("11").exists() && !base.join("old.pdf").exists());
        assert!(base.join("22").join("a.eml").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[::core::prelude::v1::test]
    fn emails_are_known_by_their_name() {
        assert!(is_email("Hello.eml") && is_email("OLD.EML"));
        assert!(!is_email("eml") && !is_email("a.eml.pdf") && !is_email("a.html"));
    }

    #[::core::prelude::v1::test]
    fn unique_writes_never_overwrite() {
        let dir = std::env::temp_dir().join(format!("bolide-attach-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let p0 = write_unique(&dir, "report.pdf", b"first", false).unwrap();
        let p1 = write_unique(&dir, "report.pdf", b"second", false).unwrap();
        let p2 = write_unique(&dir, "report.pdf", b"third", false).unwrap();
        assert_eq!(p0.file_name().unwrap(), "report.pdf");
        assert_eq!(p1.file_name().unwrap(), "report (1).pdf");
        assert_eq!(p2.file_name().unwrap(), "report (2).pdf");
        assert_eq!(fs::read(&p0).unwrap(), b"first");
        assert_eq!(fs::read(&p1).unwrap(), b"second");
        assert_eq!(fs::read(&p2).unwrap(), b"third");

        let _ = fs::remove_dir_all(&dir);
    }

    #[::core::prelude::v1::test]
    fn icons_and_kinds_resolve_cleanly() {
        for name in [
            "report.pdf",
            "archive.zip",
            "sheet.xlsx",
            "slides.pptx",
            "invite.ics",
            "card.vcf",
            "forwarded.eml",
            "main.rs",
            "unknown.bin",
        ] {
            let icon = attachment_icon(name, "application/octet-stream");
            assert!(
                crate::icons::resolve_icon_name(icon).is_some(),
                "attachment icon `{icon}` missing from Lucide catalog"
            );
        }
        assert_eq!(attachment_icon("pic.png", "image/png"), "image");
        assert_eq!(attachment_icon("clip.mp4", "video/mp4"), "film");
        assert_eq!(attachment_icon("song.mp3", "audio/mpeg"), "music");
        assert_eq!(attachment_kind("pic.png", "image/png"), "PNG image");
        assert_eq!(
            attachment_kind("doc.docx", "application/octet-stream"),
            "DOCX file"
        );
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(2048), "2.0 KB");
        assert_eq!(
            split_name_ext("quarterly-report.pdf"),
            ("quarterly-report", ".pdf")
        );
        assert_eq!(split_name_ext("backup.tar.gz"), ("backup", ".tar.gz"));
        assert_eq!(split_name_ext("README"), ("README", ""));
        assert_eq!(split_name_ext(".hidden"), (".hidden", ""));
    }
}
