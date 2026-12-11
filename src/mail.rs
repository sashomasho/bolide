use anyhow::{Context, Result, bail};
use base64::Engine;
use mail_parser::{AddressList, Message, MessageParser};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Clone, Debug)]
pub struct ParsedEmail {
    pub source_label: String,
    pub subject: String,
    pub from: String,
    pub to: String,
    pub date: String,
    pub html: String,
    pub had_html_part: bool,
}

/// Load an email from either a single Maildir message file or a Maildir folder.
///
/// When given a directory, this checks `new/` and `cur/` (standard Maildir layout)
/// or the directory itself, and picks the most recently modified message that
/// contains an HTML body (falling back to the newest parseable message).
pub fn load_email(path: &Path) -> Result<ParsedEmail> {
    if path.is_file() {
        let raw = fs::read(path)
            .with_context(|| format!("failed to read email file: {}", path.display()))?;
        return parse_rfc822(&raw, path.display().to_string());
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
            if parsed.had_html_part {
                return Ok(parsed);
            }
            if fallback.is_none() {
                fallback = Some(parsed);
            }
        }

        return fallback.with_context(|| {
            format!("no parseable email messages found in {}", path.display())
        });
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
    entries.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(entries.into_iter().map(|(_, p)| p).collect())
}

pub fn parse_rfc822(raw: &[u8], source_label: String) -> Result<ParsedEmail> {
    let message = MessageParser::default()
        .parse(raw)
        .context("failed to parse RFC 5322 / MIME email")?;

    let subject = message
        .subject()
        .unwrap_or("(No subject)")
        .trim()
        .to_string();
    let from = format_address(message.from()).unwrap_or_else(|| "(Unknown sender)".into());
    let to = format_address(message.to()).unwrap_or_else(|| "(No recipients)".into());
    let date = message
        .date()
        .map(|d| d.to_rfc3339())
        .unwrap_or_else(|| "(Unknown date)".into());

    let (mut html, had_html_part) = if let Some(html_body) = message.body_html(0) {
        (html_body.into_owned(), true)
    } else if let Some(text_body) = message.body_text(0) {
        (plain_text_to_rich_html(&text_body), false)
    } else {
        ("<p><em>(Empty email body)</em></p>".to_string(), false)
    };

    html = inline_cid_images(&message, html);

    Ok(ParsedEmail {
        source_label,
        subject,
        from,
        to,
        date,
        html,
        had_html_part,
    })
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

/// Format a plain-text email into clean semantic HTML for native GPUI `TextView`:
/// preserves line breaks, renders `>` reply quotes as `<blockquote>`, and
/// auto-links `http://` / `https://` URLs.
fn plain_text_to_rich_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 64);
    let mut in_paragraph = false;
    let mut in_quote = false;
    let mut need_br = false;

    let close_all = |out: &mut String, in_p: &mut bool, in_q: &mut bool, br: &mut bool| {
        if *in_p {
            out.push_str("</p>");
            *in_p = false;
        }
        if *in_q {
            out.push_str("</blockquote>");
            *in_q = false;
        }
        *br = false;
    };

    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            close_all(&mut out, &mut in_paragraph, &mut in_quote, &mut need_br);
            continue;
        }

        if let Some(quoted) = line.strip_prefix('>') {
            if in_paragraph {
                out.push_str("</p>");
                in_paragraph = false;
                need_br = false;
            }
            if !in_quote {
                out.push_str("<blockquote>");
                in_quote = true;
            } else if need_br {
                out.push_str("<br>");
            }
            let content = quoted.strip_prefix(' ').unwrap_or(quoted);
            linkify_and_escape(content, &mut out);
            need_br = true;
        } else {
            if in_quote {
                out.push_str("</blockquote>");
                in_quote = false;
                need_br = false;
            }
            if !in_paragraph {
                out.push_str("<p>");
                in_paragraph = true;
            } else if need_br {
                out.push_str("<br>");
            }
            linkify_and_escape(line, &mut out);
            need_br = true;
        }
    }

    close_all(&mut out, &mut in_paragraph, &mut in_quote, &mut need_br);
    if out.is_empty() {
        "<p><em>(Empty email body)</em></p>".to_string()
    } else {
        out
    }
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
        let trimmed_url = raw_url.trim_end_matches(|c: char| matches!(c, '.' | ',' | ';' | ':' | ')' | ']' | '!' | '?'));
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
    ParsedEmail {
        source_label: "Built-in sample (--sample)".to_string(),
        subject: "Weekly Release Digest — Comparing TextView vs WebView".to_string(),
        from: "GPUI Mail Bot <bot@example.com>".to_string(),
        to: "Alex <alex@example.com>".to_string(),
        date: "2026-12-11T01:00:00Z".to_string(),
        had_html_part: true,
        html: r#"<!doctype html>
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
      <p style="margin:6px 0 0;opacity:0.9;">Native Wayland GPUI &middot; <code>Blitz</code> (pure-Rust HTML/CSS) &amp; <code>TextView::html</code></p>
    </div>
    <div class="content">
      <p>Hi <strong>Alex</strong>, here is a typical <em>marketing / newsletter</em> email with CSS layout, tables, and styled buttons.</p>
      <blockquote>
        Compare <code>Blitz</code> (full CSS layout, gradients, cards, tables, remote images) with <code>TextView::html</code> (fast semantic GPUI text) — both running natively on Wayland with zero GTK or WebKitGTK.
      </blockquote>
      <h2>Summary Table</h2>
      <table>
        <thead>
          <tr><th>Renderer</th><th>CSS Support</th><th>Wayland</th></tr>
        </thead>
        <tbody>
          <tr><td><code>Blitz</code></td><td>Stylo CSS + Taffy layout</td><td>Native (pure Rust)</td></tr>
          <tr><td><code>TextView::html</code></td><td>Semantic tags only</td><td>Native (pure GPUI)</td></tr>
        </tbody>
      </table>
      <ul>
        <li>Pass a Maildir file: <code>cargo run -- ~/Mail/INBOX/cur/171234...:2,S</code></li>
        <li>Or pass a Maildir folder: <code>cargo run -- ~/Mail/INBOX</code></li>
      </ul>
      <p>
        <strong>Remote image test:</strong> click <em>Load Remote Images</em> in the toolbar to allow HTTPS images in Blitz:<br />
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
        assert!(parsed.had_html_part);
        assert!(parsed.html.contains("data:image/png;base64,iVBORw0KGgo="));
    }

    #[test]
    fn formats_plain_text_with_quotes_and_links() {
        let html = plain_text_to_rich_html(
            "Hello there!\nSee https://gpui.rs.\n\n> Previous message\n> line 2\n",
        );
        assert!(html.contains("<p>Hello there!<br>See <a href=\"https://gpui.rs\">https://gpui.rs</a>.</p>"));
        assert!(html.contains("<blockquote>Previous message<br>line 2</blockquote>"));
    }
}
