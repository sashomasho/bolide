//! Signatures and encryption (PGP/MIME and S/MIME). The notmuch CLI does the
//! crypto (`notmuch show --verify / --decrypt=true`, which call GnuPG or
//! gpgsm): that way the user's keyring, gpg-agent and notmuch's `[crypto]`
//! settings all apply, and no crypto code lives here. Only messages with a
//! `multipart/signed` part are verified, and only when the body is shown.
//!
//! Decrypting rebuilds the message with each encrypted part replaced by its
//! plaintext, so the usual body, attachment, filter and inline-image code
//! works on it unchanged ([`read_message`] hands it out by file path). The
//! plaintext stays in memory: never written to disk or to the database.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use serde_json::Value;

/// Whether the message has a signed part worth verifying.
pub fn has_signature(msg: &mail_parser::Message) -> bool {
    msg.parts().any(|p| {
        p.content_type().is_some_and(|ct| {
            ct.ctype().eq_ignore_ascii_case("multipart")
                && ct
                    .subtype()
                    .is_some_and(|s| s.eq_ignore_ascii_case("signed"))
        })
    })
}

#[derive(Debug, PartialEq, Clone, Copy, PartialOrd)]
pub enum SigLevel {
    /// Valid signature by a certified key whose address matches From.
    Good,
    /// Can't vouch for the sender: unknown or uncertified key, expired,
    /// another address than From, or only part of the message is signed.
    Warn,
    /// The signed text was changed, or the key is revoked.
    Bad,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Signatures {
    /// The worst of all signatures (and `Warn` at best when only part of
    /// the message is signed).
    pub level: SigLevel,
    /// One line for the banner.
    pub summary: String,
    /// One line per signature (fingerprint, dates, problems).
    pub details: Vec<String>,
    /// The whole message is signed, not just one part.
    pub whole: bool,
}

/// Verifies the signatures of message `message_id` (file `path`); `None` if
/// it has none. For a decrypted message, the result of the decryption run
/// (signatures inside the encrypted part included). Blocking: runs notmuch.
pub fn verify_message(message_id: &str, path: &Path) -> Result<Option<Signatures>, String> {
    if let Some(d) = decrypted(path) {
        return Ok(d.sigs.clone());
    }
    let (out, _) = notmuch_show(
        &["--format=json", "--verify", "--include-html=false"],
        message_id,
    )?;
    let json: Value = serde_json::from_slice(&out).map_err(|e| e.to_string())?;
    Ok(summarize(&json))
}

/// The message `notmuch show --format=json` printed. Output is
/// `[thread [[message, replies]…]]`; with `--entire-thread=false` the
/// messages before it in the thread are `null`, so a reply is deeper in.
fn shown_message(json: &Value) -> Option<&Value> {
    fn in_forest(forest: &Value) -> Option<&Value> {
        forest.as_array()?.iter().find_map(|node| {
            let pair = node.as_array()?;
            match pair.first() {
                Some(m) if m.is_object() => Some(m),
                _ => pair.get(1).and_then(in_forest),
            }
        })
    }
    json.as_array()?.iter().find_map(in_forest)
}

/// `raw` with its Subject field replaced by `subject` (added if missing).
fn set_subject(raw: &[u8], subject: &str) -> Vec<u8> {
    let body_at = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map(|i| i + 2)
        .or_else(|| raw.windows(2).position(|w| w == b"\n\n").map(|i| i + 1))
        .unwrap_or(raw.len());
    let subject = subject.replace(['\r', '\n'], " ");
    let mut head: Vec<u8> = header_fields(&raw[..body_at])
        .into_iter()
        .filter(|f| field_name(f) != "subject")
        .flatten()
        .copied()
        .collect();
    head.extend_from_slice(format!("Subject: {subject}\r\n").as_bytes());
    head.extend_from_slice(&raw[body_at..]);
    head
}

/// `notmuch show <args> --entire-thread=false id:...`: (stdout, stderr).
fn notmuch_show(args: &[&str], message_id: &str) -> Result<(Vec<u8>, String), String> {
    let out = Command::new("notmuch")
        .arg("show")
        .args(args)
        .arg("--entire-thread=false")
        .arg(id_query(message_id))
        .output()
        .map_err(|e| format!("could not run notmuch: {e}"))?;
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !out.status.success() {
        return Err(format!("notmuch show failed: {stderr}"));
    }
    Ok((out.stdout, stderr))
}

// ---- encryption ----

/// Whether a part is encrypted: PGP/MIME, or S/MIME enveloped data.
fn is_encrypted_part(p: &mail_parser::MessagePart) -> bool {
    p.content_type().is_some_and(|ct| {
        let sub = ct.subtype().unwrap_or("").to_ascii_lowercase();
        match ct.ctype().to_ascii_lowercase().as_str() {
            "multipart" => sub == "encrypted",
            "application" if sub == "pkcs7-mime" || sub == "x-pkcs7-mime" => !ct
                .attribute("smime-type")
                .is_some_and(|t| t.eq_ignore_ascii_case("signed-data")),
            _ => false,
        }
    })
}

/// Whether some encrypted part sits inside the message (next to parts in the
/// clear) rather than being the whole message.
fn partly_encrypted(original: &[u8]) -> bool {
    crate::mail::message::parse_message(original).is_some_and(|m| has_clear_parts(&m))
}

/// An armored PGP block written into the text itself (inline PGP), which
/// notmuch neither decrypts nor verifies: only PGP/MIME and S/MIME are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlinePgp {
    Encrypted,
    Signed,
}

/// The inline PGP block `text` holds, if any (an encrypted one wins). Only
/// lines that are the armor line alone count, so quoted ones (`> -----…`)
/// don't.
pub fn inline_pgp(text: &str) -> Option<InlinePgp> {
    let mut found = None;
    for line in text.lines() {
        match line.trim() {
            "-----BEGIN PGP MESSAGE-----" => return Some(InlinePgp::Encrypted),
            "-----BEGIN PGP SIGNED MESSAGE-----" => found = Some(InlinePgp::Signed),
            _ => {}
        }
    }
    found
}

/// [`partly_encrypted`] for a parsed message. A `multipart/signed` around the
/// encryption (encrypt-then-sign) adds nothing readable: it doesn't count.
pub fn has_clear_parts(msg: &mail_parser::Message) -> bool {
    msg.parts().any(|p| {
        if !is_encrypted_part(&p) {
            return false;
        }
        let mut up = p.parent();
        while let Some(q) = up {
            if !is_multipart_signed(&q) {
                return true;
            }
            up = q.parent();
        }
        false
    })
}

fn is_multipart_signed(p: &mail_parser::MessagePart) -> bool {
    p.content_type().is_some_and(|ct| {
        ct.ctype().eq_ignore_ascii_case("multipart")
            && ct
                .subtype()
                .is_some_and(|s| s.eq_ignore_ascii_case("signed"))
    })
}

/// A part of the encryption itself (the PGP/MIME control part, the
/// ciphertext): never shown as an attachment.
pub fn inside_encrypted(p: &mail_parser::MessagePart) -> bool {
    is_encrypted_part(p) || p.parent().is_some_and(|q| is_encrypted_part(&q))
}

/// Whether the message has an encrypted part.
pub fn is_encrypted(msg: &mail_parser::Message) -> bool {
    msg.parts().any(|p| is_encrypted_part(&p))
}

/// A decrypted message: the rebuilt raw message and notmuch's JSON for it
/// (signature results).
pub struct Decrypted {
    /// Shared, not copied, by every reader (body, headers, parts, attachments).
    pub raw: Arc<Vec<u8>>,
    /// The signatures found while decrypting (inside the encryption too),
    /// kept instead of notmuch's JSON, which held the plaintext once more.
    sigs: Option<Signatures>,
    /// Only part of the message was encrypted: the rest (text, HTML,
    /// attachments) came in the clear and may not be from the sender of the
    /// encrypted part (anyone can wrap a ciphertext they got hold of).
    pub partial: bool,
}

/// Recently decrypted messages by file, newest last. Memory only.
static CACHE: Mutex<VecDeque<(PathBuf, Arc<Decrypted>)>> = Mutex::new(VecDeque::new());
const CACHE_MAX: usize = 50;

/// The decrypted version of the message in `path`, if it was decrypted this session.
pub fn decrypted(path: &Path) -> Option<Arc<Decrypted>> {
    CACHE
        .lock()
        .ok()?
        .iter()
        .find(|(p, _)| p == path)
        .map(|(_, d)| d.clone())
}

/// The message in `path` as the app reads it: the decrypted version when
/// there is one, else the file, with files written into its text as
/// attachments (`uuencode.rs`).
pub fn read_message(path: &Path) -> std::io::Result<Vec<u8>> {
    let raw = read_unsplit(path)?;
    Ok(crate::mail::uuencode::to_attachments(&raw).unwrap_or(raw))
}

/// [`read_message`] with the files still in the text.
pub fn read_unsplit(path: &Path) -> std::io::Result<Vec<u8>> {
    match decrypted(path) {
        Some(d) => Ok(d.raw.as_ref().clone()),
        None => std::fs::read(path),
    }
}

/// Decrypts message `message_id` (file `path`; GnuPG may ask for the
/// passphrase). Afterwards its body, attachments and signatures come from
/// the plaintext. Blocking: runs notmuch.
pub fn decrypt_message(message_id: &str, path: &Path) -> Result<(), String> {
    if decrypted(path).is_some() {
        return Ok(());
    }
    let d = Arc::new(decrypt(message_id, path)?);
    let mut cache = CACHE.lock().map_err(|e| e.to_string())?;
    cache.push_back((path.to_path_buf(), d));
    while cache.len() > CACHE_MAX {
        cache.pop_front();
    }
    Ok(())
}

fn decrypt(message_id: &str, path: &Path) -> Result<Decrypted, String> {
    let (out, stderr) = notmuch_show(
        &[
            "--format=json",
            "--decrypt=true",
            "--verify",
            "--include-html=false",
        ],
        message_id,
    )?;
    let json: Value = serde_json::from_slice(&out).map_err(|e| e.to_string())?;
    let mut parts = Vec::new();
    let msg = shown_message(&json).ok_or("notmuch showed no message")?;
    for p in msg
        .get("body")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        encrypted_parts(p, &mut parts);
    }
    if parts.is_empty() {
        return Err("the message has no encrypted part".into());
    }
    let mut plain = Vec::new();
    for p in &parts {
        let ok = p.pointer("/encstatus/0/status").and_then(Value::as_str) == Some("good");
        // The decrypted content is the last child (PGP/MIME: after the
        // "Version: 1" control part).
        let child = p
            .get("content")
            .and_then(Value::as_array)
            .and_then(|c| c.last());
        match child {
            Some(child) if ok => plain.push(entity(message_id, child)?),
            _ => {
                // notmuch prints GnuPG's reason ("No secret key") on stderr.
                let why = stderr
                    .lines()
                    .rfind(|l| !l.is_empty())
                    .unwrap_or("no usable secret key");
                let why = why
                    .trim_start_matches("Failed to decrypt part: ")
                    .trim_start_matches("Decryption failed: ");
                return Err(format!("Cannot decrypt: {why}"));
            }
        }
    }
    let original = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut raw = splice(&original, &plain)?;
    // Protected headers: notmuch shows the real Subject (the outer one was a
    // stand-in like "..."); the rebuilt parts don't carry it.
    if msg
        .pointer("/crypto/decrypted/header-mask/Subject")
        .is_some()
        && let Some(subject) = msg.pointer("/headers/Subject").and_then(Value::as_str)
    {
        raw = set_subject(&raw, subject);
    }
    Ok(Decrypted {
        raw: Arc::new(raw),
        sigs: summarize(&json),
        partial: partly_encrypted(&original),
    })
}

/// notmuch JSON parts with a decryption status, depth first.
fn encrypted_parts<'a>(part: &'a Value, out: &mut Vec<&'a Value>) {
    if part.get("encstatus").is_some() {
        out.push(part);
        return; // what is inside is the plaintext, not more encrypted parts of the original
    }
    for c in part
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        encrypted_parts(c, out);
    }
}

/// The decrypted MIME entity (headers and body) of notmuch part `child`.
/// `--format=raw --part` gives a multipart with its headers, but only the
/// decoded content of a single part: its headers are rebuilt from the JSON.
fn entity(message_id: &str, child: &Value) -> Result<Vec<u8>, String> {
    let n = child
        .get("id")
        .and_then(Value::as_u64)
        .ok_or("decrypted part without id")?;
    let (body, _) = notmuch_show(
        &["--format=raw", "--decrypt=true", &format!("--part={n}")],
        message_id,
    )?;
    // From the mail: no line breaks into the header block we build.
    let ct = child
        .get("content-type")
        .and_then(Value::as_str)
        .unwrap_or("text/plain")
        .replace(['\r', '\n'], " ");
    let ct = ct.as_str();
    if ct.to_ascii_lowercase().starts_with("multipart/") {
        return Ok(body);
    }
    if ct.to_ascii_lowercase().starts_with("message/") {
        return Ok([format!("Content-Type: {ct}\r\n\r\n").into_bytes(), body].concat());
    }
    let field = |k: &str| child.get(k).and_then(Value::as_str);
    let quote = |v: &str| v.replace(['"', '\\', '\r', '\n'], "_");
    let mut h = format!("Content-Type: {ct}");
    if let Some(cs) = field("content-charset") {
        h += &format!("; charset=\"{}\"", quote(cs));
    } else if ct.to_ascii_lowercase().starts_with("text/") {
        h += "; charset=\"utf-8\"";
    }
    if let Some(f) = field("filename") {
        h += &format!("; name=\"{}\"", quote(f));
    }
    h += "\r\n";
    if let Some(d) = field("content-disposition") {
        h += &format!("Content-Disposition: {}", quote(d));
        if let Some(f) = field("filename") {
            h += &format!("; filename=\"{}\"", quote(f));
        }
        h += "\r\n";
    }
    if let Some(cid) = field("content-id") {
        h += &format!("Content-ID: <{}>\r\n", quote(cid.trim_matches(['<', '>'])));
    }
    h += "Content-Transfer-Encoding: base64\r\n\r\n";
    Ok([h.into_bytes(), base64_lines(&body)].concat())
}

/// `original` with its encrypted parts (in document order) replaced by
/// `plain`. A whole-message encryption keeps the outer header fields, minus
/// the MIME ones and those the plaintext brings ("protected headers": the
/// real Subject when the outer one is "...").
fn splice(original: &[u8], plain: &[Vec<u8>]) -> Result<Vec<u8>, String> {
    let msg = crate::mail::message::parse_message(original).ok_or("could not parse message")?;
    let enc: Vec<_> = msg.parts().filter(is_encrypted_part).collect();
    if enc.len() != plain.len() {
        return Err(format!(
            "unsupported structure: {} encrypted parts, {} decrypted",
            enc.len(),
            plain.len()
        ));
    }
    let mut out = original.to_vec();
    // Back to front, so the earlier offsets stay valid.
    for (p, text) in enc.iter().zip(plain).rev() {
        let (start, end) = (p.offset_header() as usize, p.offset_end() as usize);
        // Parts inside one another would leave a later range past the end.
        if start > end || end > out.len() {
            return Err("unsupported structure: overlapping encrypted parts".into());
        }
        if p.parent().is_none() {
            let inner: Vec<String> = header_fields(text).iter().map(|f| field_name(f)).collect();
            let mut head: Vec<u8> = header_fields(&original[..p.offset_body() as usize])
                .into_iter()
                .filter(|f| {
                    let n = field_name(f);
                    !n.starts_with("content-") && n != "mime-version" && !inner.contains(&n)
                })
                .flatten()
                .copied()
                .collect();
            head.extend_from_slice(b"MIME-Version: 1.0\r\n");
            head.extend_from_slice(text);
            out = head;
        } else {
            let text = text.strip_suffix(b"\n").unwrap_or(text);
            let text = text.strip_suffix(b"\r").unwrap_or(text);
            out.splice(start..end, text.iter().copied());
        }
    }
    Ok(out)
}

/// The header fields of a header block, each with its continuation lines
/// and line breaks; stops at the blank line.
pub(super) fn header_fields(block: &[u8]) -> Vec<&[u8]> {
    let mut fields: Vec<&[u8]> = Vec::new();
    let mut pos = 0;
    let mut start = 0;
    for line in block.split_inclusive(|&b| b == b'\n') {
        if line == b"\n" || line == b"\r\n" {
            break;
        }
        if !line.starts_with(b" ") && !line.starts_with(b"\t") && pos > start {
            fields.push(&block[start..pos]);
            start = pos;
        }
        pos += line.len();
    }
    if pos > start {
        fields.push(&block[start..pos]);
    }
    fields
}

pub(super) fn field_name(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == b':').unwrap_or(0);
    String::from_utf8_lossy(&field[..end])
        .trim()
        .to_ascii_lowercase()
}

/// Base64 in 76-character CRLF lines.
pub(super) fn base64_lines(data: &[u8]) -> Vec<u8> {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = Vec::with_capacity(data.len() * 4 / 3 + data.len() / 38 + 4);
    for (i, c) in data.chunks(3).enumerate() {
        if i > 0 && i % 19 == 0 {
            out.extend_from_slice(b"\r\n");
        }
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        out.push(A[(n >> 18) as usize & 63]);
        out.push(A[(n >> 12) as usize & 63]);
        out.push(if c.len() > 1 {
            A[(n >> 6) as usize & 63]
        } else {
            b'='
        });
        out.push(if c.len() > 2 {
            A[n as usize & 63]
        } else {
            b'='
        });
    }
    out.extend_from_slice(b"\r\n");
    out
}

/// `id:"..."` with quotes doubled (Xapian query syntax).
fn id_query(id: &str) -> String {
    format!("id:\"{}\"", id.replace('"', "\"\""))
}

/// One signed part's statuses, from `notmuch show` JSON.
struct SignedPart<'a> {
    statuses: &'a [Value],
}

fn signed_parts<'a>(part: &'a Value, out: &mut Vec<SignedPart<'a>>) {
    if let Some(s) = part.get("sigstatus").and_then(Value::as_array) {
        out.push(SignedPart { statuses: s });
    }
    if let Some(children) = part.get("content").and_then(Value::as_array) {
        for c in children {
            signed_parts(c, out);
        }
    }
}

/// The sender's address, lowercased: only when From holds exactly one
/// mailbox (parsed properly: comments, quotes, groups). With two
/// (`Victim <v@corp>, Attacker <a@evil>`) or none, no signature can be "from
/// the sender".
fn sender_address(from: &str) -> Option<String> {
    let raw = format!("From: {}\r\n\r\n", from.replace(['\r', '\n'], " "));
    let msg = crate::mail::message::parse_message(raw.as_bytes())?;
    let mut boxes = msg.from()?.mailboxes();
    let only = boxes.next()?;
    if boxes.next().is_some() {
        return None;
    }
    only.address()
        .map(|a| a.trim().to_ascii_lowercase())
        .filter(|a| !a.is_empty())
}

fn short_key(s: &Value) -> String {
    let fpr = s
        .get("fingerprint")
        .or_else(|| s.get("keyid"))
        .and_then(Value::as_str)
        .unwrap_or("?");
    // Spaced groups of four, like gpg prints them.
    fpr.as_bytes()
        .chunks(4)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Level and description of one signature status.
fn judge(s: &Value, from: &str) -> (SigLevel, String) {
    let status = s.get("status").and_then(Value::as_str).unwrap_or("error");
    let errors: Vec<&str> = s
        .get("errors")
        .and_then(Value::as_object)
        .map(|m| {
            m.iter()
                .filter(|(_, v)| v.as_bool() == Some(true))
                .map(|(k, _)| k.as_str())
                .collect()
        })
        .unwrap_or_default();
    let userid = s.get("userid").and_then(Value::as_str);
    let email = s
        .get("email")
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase);
    let key = short_key(s);
    // Problems first: a "good" status with a revoked or expired key is not good.
    match status {
        "bad" => (
            SigLevel::Bad,
            format!("BAD signature: the signed text was changed after signing (key {key})"),
        ),
        _ if errors.contains(&"key-revoked") => {
            (SigLevel::Bad, format!("Signed with a revoked key ({key})"))
        }
        _ if errors.contains(&"key-missing") => (
            SigLevel::Warn,
            format!("Cannot verify: the signer's key is not in your keyring ({key})"),
        ),
        _ if errors.contains(&"key-expired") || errors.contains(&"sig-expired") => {
            (SigLevel::Warn, format!("Signature or key expired ({key})"))
        }
        "good" if errors.is_empty() => match (userid, email) {
            // Good only when the key's address is the sender's (fail closed).
            (Some(uid), Some(e)) if sender_address(from).is_some_and(|s| s == e) => {
                (SigLevel::Good, format!("Good signature from {uid}"))
            }
            (Some(uid), Some(_)) => (
                SigLevel::Warn,
                format!("Good signature, but from {uid}, not the sender address"),
            ),
            (Some(uid), None) => (
                SigLevel::Warn,
                format!(
                    "Good signature from {uid}, but the key has no address to match the sender"
                ),
            ),
            (None, _) => (
                SigLevel::Warn,
                format!("Valid signature by a key you have not certified ({key})"),
            ),
        },
        _ => {
            let why = if errors.is_empty() {
                "unknown error".to_string()
            } else {
                errors.join(", ")
            };
            (
                SigLevel::Warn,
                format!("Cannot verify the signature: {why} ({key})"),
            )
        }
    }
}

/// From `notmuch show --format=json` output for one message.
fn summarize(json: &Value) -> Option<Signatures> {
    let msg = shown_message(json)?;
    let from = msg
        .pointer("/headers/From")
        .and_then(Value::as_str)
        .unwrap_or("");
    let mut parts = Vec::new();
    for p in msg.get("body").and_then(Value::as_array)? {
        signed_parts(p, &mut parts);
    }
    let judged: Vec<(SigLevel, String)> = parts
        .iter()
        .flat_map(|p| p.statuses.iter().map(|s| judge(s, from)))
        .collect();
    if judged.is_empty() {
        return None;
    }
    // notmuch reports `crypto.signed` only when the message as a whole is.
    let whole = msg.pointer("/crypto/signed").is_some();
    let worst = judged
        .iter()
        .map(|(l, _)| *l)
        .fold(SigLevel::Good, |a, b| if b > a { b } else { a });
    let level = if whole || worst == SigLevel::Bad {
        worst
    } else {
        SigLevel::Warn
    };
    // The worst one speaks for all.
    let first = judged
        .iter()
        .find(|(l, _)| *l == worst)
        .map(|(_, d)| d.clone())
        .unwrap_or_default();
    let summary = if whole {
        first
    } else {
        format!("Only part of this message is signed · {first}")
    };
    let details = parts
        .iter()
        .flat_map(|p| p.statuses.iter())
        .zip(&judged)
        .map(|(s, (_, d))| {
            let created = s
                .get("created")
                .and_then(Value::as_i64)
                .map(|t| format!(" · signed {}", date(t)))
                .unwrap_or_default();
            format!("{d}{created}")
        })
        .collect();
    Some(Signatures {
        level,
        summary,
        details,
        whole,
    })
}

/// YYYY-MM-DD (UTC) of a Unix time.
fn date(t: i64) -> String {
    // Civil from days (Howard Hinnant's algorithm).
    let z = t.div_euclid(86400) + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn show(from: &str, whole: bool, body: Value) -> Value {
        let crypto = if whole {
            json!({"signed": {"status": []}})
        } else {
            json!({})
        };
        json!([[[{"headers": {"From": from}, "crypto": crypto, "body": [body]}, []]]])
    }
    fn signed(status: Value) -> Value {
        json!({"id": 1, "content-type": "multipart/signed", "sigstatus": [status],
               "content": [{"id": 2, "content-type": "text/plain"}]})
    }
    const ALICE: &str = "Alice Test <alice@example.invalid>";

    #[::core::prelude::v1::test]
    fn good_signature_from_the_sender() {
        let s = summarize(&show(
            ALICE,
            true,
            signed(json!({"status": "good", "fingerprint": "BECFAB03C7E3BC1A",
            "created": 1795423102, "userid": ALICE, "email": "Alice@example.invalid"})),
        ))
        .unwrap();
        assert_eq!(s.level, SigLevel::Good);
        assert_eq!(s.summary, format!("Good signature from {ALICE}"));
        assert_eq!(
            s.details,
            [format!("Good signature from {ALICE} · signed 2026-11-23")]
        );
        assert!(s.whole);
    }

    #[::core::prelude::v1::test]
    fn other_address_or_uncertified_key_warns() {
        let other = summarize(&show(
            "Eve <eve@example.invalid>",
            true,
            signed(json!({"status": "good",
            "fingerprint": "AAAA", "userid": ALICE, "email": "alice@example.invalid"})),
        ))
        .unwrap();
        assert_eq!(other.level, SigLevel::Warn);
        assert!(
            other.summary.contains("not the sender address"),
            "{}",
            other.summary
        );
        let uncertified = summarize(&show(
            ALICE,
            true,
            signed(json!({"status": "good", "fingerprint": "4DEE6E11"})),
        ))
        .unwrap();
        assert_eq!(uncertified.level, SigLevel::Warn);
        assert!(
            uncertified.summary.contains("4DEE 6E11"),
            "{}",
            uncertified.summary
        );
    }

    #[::core::prelude::v1::test]
    fn good_needs_one_sender_matching_the_key_and_no_errors() {
        let sig = |extra: Value| {
            let mut v = json!({"status": "good", "fingerprint": "AAAA", "userid": ALICE, "email": "alice@example.invalid"});
            v.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            v
        };
        // Two mailboxes in From: the shown one isn't necessarily the signer.
        let two = summarize(&show(
            "Victim <v@corp.invalid>, Alice <alice@example.invalid>",
            true,
            signed(sig(json!({}))),
        ));
        assert_eq!(two.unwrap().level, SigLevel::Warn);
        // A key without an address can't vouch for the sender.
        let mut no_email = sig(json!({}));
        no_email.as_object_mut().unwrap().remove("email");
        assert_eq!(
            summarize(&show(ALICE, true, signed(no_email)))
                .unwrap()
                .level,
            SigLevel::Warn
        );
        // "good" with a revoked key is bad; with an expired one a warning.
        let revoked = sig(json!({"errors": {"key-revoked": true}}));
        assert_eq!(
            summarize(&show(ALICE, true, signed(revoked)))
                .unwrap()
                .level,
            SigLevel::Bad
        );
        let expired = sig(json!({"errors": {"key-expired": true}}));
        assert_eq!(
            summarize(&show(ALICE, true, signed(expired)))
                .unwrap()
                .level,
            SigLevel::Warn
        );
        // Comments and quotes in From are parsed, not searched for '<'.
        assert_eq!(
            sender_address("\"A <x@evil.invalid>\" <alice@example.invalid>").as_deref(),
            Some("alice@example.invalid")
        );
        assert_eq!(
            sender_address("Alice <alice@example.invalid> (not <x@evil.invalid>)").as_deref(),
            Some("alice@example.invalid")
        );
    }

    #[::core::prelude::v1::test]
    fn bad_and_missing_key() {
        let bad = summarize(&show(
            ALICE,
            true,
            signed(json!({"status": "bad", "keyid": "B1CE7D75"})),
        ))
        .unwrap();
        assert_eq!(bad.level, SigLevel::Bad);
        let missing = summarize(&show(
            ALICE,
            true,
            signed(json!({"status": "error", "keyid": "CB90",
            "errors": {"key-missing": true}})),
        ))
        .unwrap();
        assert_eq!(missing.level, SigLevel::Warn);
        assert!(missing.summary.contains("not in your keyring"));
    }

    #[::core::prelude::v1::test]
    fn partly_signed_is_at_best_a_warning() {
        let body = json!({"id": 1, "content-type": "multipart/mixed", "content": [
            {"id": 2, "content-type": "text/plain"},
            signed(json!({"status": "good", "fingerprint": "AA", "userid": ALICE, "email": "alice@example.invalid"}))]});
        let s = summarize(&show(ALICE, false, body)).unwrap();
        assert_eq!(s.level, SigLevel::Warn);
        assert!(!s.whole);
        assert!(s.summary.starts_with("Only part of this message is signed"));
    }

    const ENC: &str = "Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=e\r\n\r\n\
        --e\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n\
        --e\r\nContent-Type: application/octet-stream\r\n\r\n-----BEGIN PGP MESSAGE-----\r\n--e--\r\n";

    #[::core::prelude::v1::test]
    fn whole_message_keeps_outer_headers_and_takes_protected_ones() {
        let original =
            format!("From: A <a@x.invalid>\r\nSubject: ...\r\n X\r\nMIME-Version: 1.0\r\n{ENC}");
        let inner =
            b"Content-Type: text/plain; protected-headers=v1\r\nSubject: Real\r\n\r\nsecret\r\n"
                .to_vec();
        let out = splice(original.as_bytes(), &[inner]).unwrap();
        let msg = mail_parser::MessageParser::new().parse(&out).unwrap();
        assert_eq!(msg.subject(), Some("Real"));
        assert_eq!(
            msg.from().and_then(|f| f.first()).and_then(|a| a.address()),
            Some("a@x.invalid")
        );
        assert_eq!(msg.body_text(0).as_deref().map(str::trim), Some("secret"));
        assert!(!is_encrypted(&msg));
    }

    #[::core::prelude::v1::test]
    fn partial_encryption_is_noticed() {
        let whole = format!("From: A <a@x.invalid>\r\nMIME-Version: 1.0\r\n{ENC}");
        assert!(!partly_encrypted(whole.as_bytes()));
        let nested = format!(
            "Subject: s\r\nContent-Type: multipart/mixed; boundary=m\r\n\r\n\
            --m\r\nContent-Type: text/plain\r\n\r\nintro\r\n--m\r\n{ENC}\r\n--m--\r\n"
        );
        assert!(partly_encrypted(nested.as_bytes()));
        // Encrypt-then-sign: the signature wrapper is not content in the clear.
        let signed = format!(
            "Subject: s\r\nContent-Type: multipart/signed; protocol=\"application/pgp-signature\"; boundary=s\r\n\r\n\
            --s\r\n{ENC}\r\n--s\r\nContent-Type: application/pgp-signature\r\n\r\nSIG\r\n--s--\r\n"
        );
        assert!(!partly_encrypted(signed.as_bytes()));
    }

    #[::core::prelude::v1::test]
    fn nested_part_is_replaced_in_place() {
        let original = format!(
            "Subject: s\r\nContent-Type: multipart/mixed; boundary=m\r\n\r\n\
            --m\r\nContent-Type: text/plain\r\n\r\nintro\r\n--m\r\n{ENC}\r\n--m--\r\n"
        );
        let out = splice(
            original.as_bytes(),
            &[b"Content-Type: text/plain\r\n\r\nsecret\r\n".to_vec()],
        )
        .unwrap();
        let msg = mail_parser::MessageParser::new().parse(&out).unwrap();
        let texts: Vec<String> = msg
            .text_body()
            .filter_map(|p| p.text())
            .map(|t| t.trim().to_string())
            .collect();
        assert_eq!(texts, ["intro", "secret"]);
        assert!(splice(original.as_bytes(), &[]).is_err(), "count mismatch");
    }

    /// Checks a real signed message (manual: CRYPTO_TEST_ID=<message id>).
    #[::core::prelude::v1::test]
    #[ignore]
    fn verifies_a_real_message() {
        let id = std::env::var("CRYPTO_TEST_ID").unwrap();
        let out = Command::new("notmuch")
            .args(["search", "--output=files", &id_query(&id)])
            .output()
            .unwrap();
        let path = String::from_utf8_lossy(&out.stdout)
            .lines()
            .next()
            .unwrap()
            .to_string();
        let sigs = verify_message(&id, Path::new(&path)).unwrap();
        eprintln!("{sigs:#?}");
        assert!(sigs.is_some());
    }

    #[::core::prelude::v1::test]
    fn a_reply_is_found_past_the_null_messages_before_it() {
        let msg = json!({"headers": {"From": ALICE}, "body": []});
        let json = json!([[[null, [[null, [[msg.clone(), []]]]]]]]);
        assert_eq!(shown_message(&json), Some(&msg));
        assert_eq!(shown_message(&json!([[[msg.clone(), []]]])), Some(&msg));
        assert_eq!(shown_message(&json!([])), None);
    }

    #[::core::prelude::v1::test]
    fn the_protected_subject_replaces_the_outer_one() {
        let raw = b"From: a@x.invalid\r\nSubject: ...\r\n more\r\nTo: b@x.invalid\r\n\r\nbody\r\n";
        let out = set_subject(raw, "Real \u{fc}ber\r\nInjected: x");
        let msg = mail_parser::MessageParser::new().parse(&out).unwrap();
        assert_eq!(msg.subject(), Some("Real \u{fc}ber  Injected: x"));
        assert_eq!(
            msg.to().and_then(|t| t.first()).and_then(|a| a.address()),
            Some("b@x.invalid")
        );
        assert_eq!(msg.body_text(0).as_deref().map(str::trim), Some("body"));
    }

    #[::core::prelude::v1::test]
    fn inline_pgp_blocks_are_found_on_their_own_lines() {
        let signed = "Hi\r\n-----BEGIN PGP SIGNED MESSAGE-----\r\nHash: SHA256\r\n\r\ntext\r\n-----BEGIN PGP SIGNATURE-----\r\n";
        assert_eq!(inline_pgp(signed), Some(InlinePgp::Signed));
        let both = format!("{signed}\n  -----BEGIN PGP MESSAGE-----  \nhF4D\n");
        assert_eq!(inline_pgp(&both), Some(InlinePgp::Encrypted));
        assert_eq!(
            inline_pgp("> -----BEGIN PGP MESSAGE-----\n> hF4D"),
            None,
            "quoted"
        );
        assert_eq!(
            inline_pgp("see -----BEGIN PGP MESSAGE----- in the docs"),
            None
        );
        assert_eq!(inline_pgp(""), None);
    }

    #[::core::prelude::v1::test]
    fn base64_matches_the_standard() {
        assert_eq!(base64_lines(b"Man"), b"TWFu\r\n");
        assert_eq!(base64_lines(b"Ma"), b"TWE=\r\n");
        assert_eq!(base64_lines(b"M"), b"TQ==\r\n");
        let long = base64_lines(&[0u8; 60]);
        assert_eq!(
            long.split(|&b| b == b'\n').next().unwrap().len(),
            77,
            "76 chars + CR"
        );
    }

    #[::core::prelude::v1::test]
    fn unsigned_is_none_and_queries_are_quoted() {
        assert!(
            summarize(&show(
                ALICE,
                false,
                json!({"id": 1, "content-type": "text/plain"})
            ))
            .is_none()
        );
        assert_eq!(id_query("a\"b@c"), "id:\"a\"\"b@c\"");
    }
}
