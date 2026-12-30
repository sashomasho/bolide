//! Files written into the text of a message, uuencoded: how mail programs
//! sent them before MIME, and some still do.
//!
//! The message is rebuilt with each such file as an attachment, so the usual
//! body and attachment code works on it unchanged, as for a decrypted message
//! (`crypto.rs`). Signatures are checked on the original.

use crate::mail::compose::mime_from_extension;
use crate::mail::crypto::{base64_lines, field_name, header_fields};
use mail_parser::{MessagePart, PartKind};
use std::fmt::Write;
use std::path::Path;

/// A file found in a text.
#[derive(Debug, PartialEq)]
struct Embedded {
    name: String,
    data: Vec<u8>,
}

/// `raw` with the files in its plain text turned into attachments, or `None`
/// when it has none.
pub fn to_attachments(raw: &[u8]) -> Option<Vec<u8>> {
    // Nearly all mail stops here.
    if !raw
        .split(|&b| b == b'\n')
        .any(|line| line.starts_with(b"begin "))
    {
        return None;
    }
    let msg = crate::mail::message::parse_message(raw)?;
    let mut out = raw.to_vec();
    let mut found = false;
    let parts: Vec<_> = msg.parts().filter(is_plain_text).collect();
    // Back to front, so the earlier offsets stay valid.
    for part in parts.iter().rev() {
        let Some(text) = part.text() else { continue };
        let (rest, files) = split(&text);
        let (start, end) = (part.offset_header() as usize, part.offset_end() as usize);
        if files.is_empty() || start > end || end > out.len() {
            continue;
        }
        found = true;
        let mut new = Vec::new();
        if part.parent().is_none() {
            for field in header_fields(&raw[..part.offset_body() as usize]) {
                let name = field_name(field);
                if !name.starts_with("content-") && name != "mime-version" {
                    new.extend_from_slice(field);
                }
            }
            new.extend_from_slice(b"MIME-Version: 1.0\r\n");
        }
        new.extend(multipart(&rest, &files, start));
        out.splice(start..end, new);
    }
    found.then_some(out)
}

/// A text part that is not an attachment itself.
fn is_plain_text(part: &MessagePart<'_>) -> bool {
    matches!(part.kind(), PartKind::Text)
        && part.attachment_name().is_none()
        && !part
            .content_disposition()
            .is_some_and(|d| d.is_attachment())
        && matches!(
            crate::mail::message::part_mime(part).as_str(),
            // Without a type it is plain text too.
            "text/plain" | "application/octet-stream"
        )
}

/// A `multipart/mixed` of `text` and `files`. `id` tells its boundary from
/// those of the message's other parts; the content, all base64, can't hold it.
fn multipart(text: &str, files: &[Embedded], id: usize) -> Vec<u8> {
    let boundary = format!("=_bolide_uuencoded_{id}");
    let mut out = format!(
        "Content-Type: multipart/mixed; boundary=\"{boundary}\"\r\n\r\n\
         --{boundary}\r\nContent-Type: text/plain; charset=utf-8\r\n\
         Content-Transfer-Encoding: base64\r\n\r\n"
    )
    .into_bytes();
    out.extend(base64_lines(text.as_bytes()));
    for file in files {
        let mime = mime_from_extension(Path::new(&file.name))
            // Those can't be in base64.
            .filter(|mime| !mime.starts_with("message/"))
            .unwrap_or("application/octet-stream");
        let mut name = String::new();
        for b in file.name.bytes() {
            let _ = write!(name, "%{b:02X}");
        }
        out.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Type: {mime}\r\n\
                 Content-Disposition: attachment; filename*=UTF-8''{name}\r\n\
                 Content-Transfer-Encoding: base64\r\n\r\n"
            )
            .as_bytes(),
        );
        out.extend(base64_lines(&file.data));
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    out
}

/// `text` without the files in it, and those files. Anything that is not a
/// whole, valid file stays text.
fn split(text: &str) -> (String, Vec<Embedded>) {
    let mut rest = String::new();
    let mut files = Vec::new();
    let mut lines = text.split_inclusive('\n');
    while let Some(line) = lines.next() {
        if let Some(name) = begin(line) {
            let mut after = lines.clone();
            if let Some(data) = decode(&mut after) {
                let name = name.to_string();
                files.push(Embedded { name, data });
                lines = after;
                continue;
            }
        }
        rest.push_str(line);
    }
    (rest, files)
}

/// The file name in a `begin 644 name` line.
fn begin(line: &str) -> Option<&str> {
    let (mode, name) = line.strip_prefix("begin ")?.split_once(' ')?;
    let is_mode = matches!(mode.len(), 3 | 4) && mode.bytes().all(|b| matches!(b, b'0'..=b'7'));
    Some(name.trim()).filter(|name| is_mode && !name.is_empty())
}

/// The file in `lines`, up to and including its `end`.
fn decode<'a>(lines: &mut impl Iterator<Item = &'a str>) -> Option<Vec<u8>> {
    let mut data = Vec::new();
    loop {
        let line = lines.next()?.trim_end_matches(['\r', '\n']);
        if line == "end" {
            break;
        }
        decode_line(line, &mut data)?;
    }
    (!data.is_empty()).then_some(data)
}

/// Append the bytes of one line: their number, then four characters for every
/// three of them, each character six bits from the space on (or a backtick
/// for zero).
fn decode_line(line: &str, data: &mut Vec<u8>) -> Option<()> {
    let bytes = line.as_bytes();
    if !bytes.iter().all(|b| matches!(b, b' '..=b'`')) {
        return None;
    }
    let bits = |b: u8| u32::from(b - b' ') & 63;
    // Mail programs may drop spaces at the end of a line, even all of it.
    let Some((&count, body)) = bytes.split_first() else {
        return Some(());
    };
    let count = bits(count) as usize;
    let chars = count.div_ceil(3) * 4;
    // Some programs add a checksum character or two.
    if body.len() > chars + 2 {
        return None;
    }
    let from = data.len();
    for i in (0..chars).step_by(4) {
        let n = (i..i + 4).fold(0, |n, i| n << 6 | bits(*body.get(i).unwrap_or(&b' ')));
        data.extend_from_slice(&n.to_be_bytes()[1..]);
    }
    data.truncate(from + count);
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail::message::{attachment_parts, parse_message, parse_rfc822};

    const CAT: &str = "begin 644 cat.txt\r\n#0V%T\r\n`\r\nend\r\n";

    fn files(raw: &[u8]) -> Vec<(String, String, Vec<u8>)> {
        let msg = parse_message(raw).unwrap();
        attachment_parts(&msg)
            .map(|p| {
                (
                    crate::mail::attachments::part_name(&p),
                    crate::mail::message::part_mime(&p),
                    p.decoded().into_owned(),
                )
            })
            .collect()
    }

    #[::core::prelude::v1::test]
    fn a_file_in_the_text_becomes_an_attachment() {
        let raw = format!(
            "From: a@x.bg\r\nSubject: Slip\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n\
             Здравей\r\n\r\n{}Bye\r\n{CAT}",
            CAT.replace("cat.txt", "фиш 1.pdf")
        );
        let new = to_attachments(raw.as_bytes()).unwrap();
        let cat = b"Cat".to_vec();
        assert_eq!(
            files(&new),
            [
                ("фиш 1.pdf".into(), "application/pdf".into(), cat.clone()),
                ("cat.txt".into(), "text/plain".into(), cat),
            ]
        );
        let email = parse_rfc822(&new, String::new()).unwrap();
        assert_eq!(email.subject, "Slip");
        assert_eq!(email.plain_text.trim(), "Здравей\r\n\r\nBye");
        // Done once: nothing is left to find.
        assert_eq!(to_attachments(&new), None);
    }

    #[::core::prelude::v1::test]
    fn a_text_part_among_others_keeps_its_place() {
        let raw = format!(
            "From: a@x.bg\r\nMIME-Version: 1.0\r\n\
             Content-Type: multipart/mixed; boundary=\"B\"\r\n\r\n\
             --B\r\nContent-Type: text/plain\r\n\r\nOne\r\n{CAT}\r\n\
             --B\r\nContent-Type: text/plain\r\n\r\nTwo\r\n{CAT}\r\n\
             --B\r\nContent-Type: text/plain; name=\"raw.txt\"\r\n\
             Content-Disposition: attachment; filename=\"raw.txt\"\r\n\r\n{CAT}\r\n--B--\r\n"
        );
        let new = to_attachments(raw.as_bytes()).unwrap();
        let files = files(&new);
        let names: Vec<_> = files.iter().map(|f| f.0.as_str()).collect();
        assert_eq!(names, ["cat.txt", "cat.txt", "raw.txt"]);
        assert!(files[2].2.starts_with(b"begin 644"), "left as it came");
        let text = parse_rfc822(&new, String::new()).unwrap().plain_text;
        assert_eq!(text.split_whitespace().collect::<Vec<_>>(), ["One", "Two"]);
    }

    #[::core::prelude::v1::test]
    fn text_that_only_looks_like_a_file_stays() {
        for text in [
            "begin 644 cat.txt\nnot a file\nend\n",
            "begin 644 cat.txt\n#0V%T\n`\n",
            "begin 644 cat.txt\nend\n",
            "begin 999 cat.txt\n#0V%T\n`\nend\n",
            "begin the day\n#0V%T\nend\n",
            "> begin 644 cat.txt\n> #0V%T\n> `\n> end\n",
        ] {
            assert_eq!(split(text), (text.to_string(), vec![]));
        }
    }

    #[::core::prelude::v1::test]
    fn dropped_spaces_and_checksums_are_understood() {
        let data = |lines: &str| decode(&mut lines.split_inclusive('\n'));
        // Three zero bytes, written as spaces and as backticks.
        assert_eq!(data("#\n\nend\n"), Some(vec![0; 3]));
        assert_eq!(data("#````\n`\nend\n"), Some(vec![0; 3]));
        assert_eq!(data("#0V%TX\n`\nend"), Some(b"Cat".to_vec()));
        assert_eq!(data("\"0V$\n \nend\n"), Some(b"Ca".to_vec()));
    }
}
