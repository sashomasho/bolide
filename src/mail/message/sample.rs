//! The built-in email that `--sample` shows.

use super::{HeaderField, ParsedEmail, RichBody};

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
