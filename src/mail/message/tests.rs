use super::markdown::PARAGRAPH_END;
use super::rich_text::{
    MANY_PARAGRAPHS, MAX_QUOTE_LEVEL, PARAGRAPHS_PER_BLOCK, Run, escape_html, keep_spaces,
    write_html,
};
use super::text_links::linkify;
use super::*;
use ::markdown::mdast::Node;
use base64::Engine;
use std::collections::HashSet;

fn html(line: &str) -> String {
    let (mut runs, mut out) = (Vec::new(), String::new());
    linkify(line, &Run::default(), &mut runs);
    write_html(&runs, &mut out);
    out
}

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
        .html(None);
    assert!(text_html.contains("Hi!"));
    assert!(!text_html.contains("<h1>"));
}

#[test]
fn formats_plain_text_with_quotes_and_links() {
    let html = plain_text_to_rich_html(
        "Hello there!\nSee https://gpui.rs.\n\n> Previous message\n> line 2\n",
    );
    assert!(
        html.contains(
            "<p>Hello there!<br>See <a href=\"https://gpui.rs\">https://gpui.rs</a>.</p>"
        )
    );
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
        RichBody::new(converted_lines(&html2text::convert(html))).html(None),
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
    assert!(!body.html(None).contains(FOLD_SCHEME));

    let folded = body.html(Some(&HashSet::new()));
    assert!(
        folded.contains(
            "line 5</p><p><a href=\"bolide-quote:0\"><i>▸ Show 25 more lines</i></a></p>\
             </blockquote><p>mine</p><blockquote><p>short</p></blockquote>"
        ),
        "{folded}"
    );
    assert!(!folded.contains("line 6"));

    let open = body.html(Some(&HashSet::from([0])));
    assert!(
        open.contains(
            "line 5</p><p><a href=\"bolide-quote:0\"><i>▾ Hide 25 lines</i></a></p><p>line 6"
        ),
        "{open}"
    );
    assert!(open.contains("line 30</p></blockquote><p>mine</p>"));

    let search = body.search_text();
    let at = |s: &str| search.text.find(s).unwrap();
    assert_eq!(body.fold_at(&search, at("line 5\n")), None);
    assert_eq!(body.fold_at(&search, at("line 6\n")), Some(0));
    assert_eq!(body.fold_at(&search, at("line 30")), Some(0));
    assert_eq!(body.fold_at(&search, at("mine")), None);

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
    let body = RichBody::new(converted_lines(&conv));
    let search = body.search_text();
    assert_eq!(body.folds(), 1);
    assert_eq!(body.fold_at(&search, search.text.len() - 1), Some(0));
}

#[test]
fn unquoted_history_folds_below_its_header() {
    let old: String = (1..=30).map(|i| format!("old {i}\n")).collect();
    let folded = |text: &str| {
        let body = RichBody::from_plain(text).fold_history();
        (body.folds(), body.html(Some(&HashSet::new())))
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
    let body = RichBody::new(converted_lines(&html2text::convert(&conv))).fold_history();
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
    let body = RichBody::new(converted_lines(&html2text::convert(html)));
    assert!(!body.html(None).contains("href"));
    assert!(!plain_text_to_rich_html("<a href=\"bolide-quote:0\">").contains("<a "));
}

#[test]
fn spaces_that_align_text_are_kept() {
    // `_` for a no-break space.
    let kept = |line: &str, column| keep_spaces(line, column).replace('\u{a0}', "_");
    assert_eq!(kept("one two", 0), "one two");
    assert_eq!(kept("Apple     10   1.50", 0), "Apple____ 10__ 1.50");
    assert_eq!(kept("  if x {", 0), "__if x {");
    assert_eq!(kept(" context", 0), "_context", "a patch's one space too");
    assert_eq!(kept("end   ", 0), "end");
    // Tabs stop at every 8 columns, counting the quote marks before them.
    assert_eq!(kept("a\tb", 0), "a______ b");
    assert_eq!(kept("a\tb", 2), "a____ b");
    assert_eq!(kept("\tx", 0), "________x");
    assert_eq!(kept("1234567\tx", 0), "1234567 x");
    assert_eq!(kept("цена\tx", 0), "цена___ x");

    let html = plain_text_to_rich_html("> a   https://x.bg   b\n");
    assert!(
        html.contains("a\u{a0}\u{a0} <a href=\"https://x.bg\">https://x.bg</a>\u{a0}\u{a0} b"),
        "{html}"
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
    let text_html = parsed.rich_text.expect("expected text part").html(None);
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
    let text_html = parsed.rich_text.expect("expected text part").html(None);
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
        .html(None);
    assert!(parsed.text_converted);
    assert!(!text_html.contains("secret preheader"));
    assert!(
        text_html
            .contains("View Alert <a href=\"https://example.com/alerts\">[example.com/alerts]</a>")
    );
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
        rich.html(None),
        "<p>My &lt;note&gt;</p><p>The <b>letter</b></p><blockquote><p>Footer</p></blockquote>"
    );
    assert_eq!(rich.search_text().text, "My <note>\nThe letter\nFooter");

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
    let given = |name: &str| format!("\r\nContent-Disposition: attachment; filename=\"{name}\"");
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

/// What `TextView` makes of Markdown (its parser and options), written as the
/// HTML that `RichText` writes for the same body.
fn markdown_as_html(markdown: &str) -> String {
    fn write(node: &Node, out: &mut String) {
        let (open, close) = match node {
            Node::Root(_) => ("", ""),
            Node::Paragraph(_) => {
                out.push_str("<p>");
                for child in node.children().into_iter().flatten() {
                    write(child, out);
                }
                if out.ends_with(PARAGRAPH_END) {
                    out.pop();
                }
                return out.push_str("</p>");
            }
            Node::Blockquote(_) => ("<blockquote>", "</blockquote>"),
            Node::Table(_) => ("<table>", "</table>"),
            Node::TableRow(_) => ("<tr>", "</tr>"),
            Node::TableCell(_) => ("<td>", "</td>"),
            Node::Break(_) => return out.push_str("<br>"),
            Node::Text(text) => return out.push_str(&escape_html(&text.value)),
            Node::Html(tag) if ["<b>", "</b>", "<i>", "</i>"].contains(&tag.value.as_str()) => {
                return out.push_str(&tag.value);
            }
            Node::Link(link) => {
                out.push_str(&format!("<a href=\"{}\">", escape_html(&link.url)));
                ("", "</a>")
            }
            other => panic!("not from plain text: {other:?}"),
        };
        out.push_str(open);
        for child in node.children().into_iter().flatten() {
            write(child, out);
        }
        out.push_str(close);
    }
    let mut options = ::markdown::ParseOptions::gfm();
    options.constructs.math_text = true;
    options.constructs.math_flow = true;
    let mut out = String::new();
    write(&::markdown::to_mdast(markdown, &options).unwrap(), &mut out);
    out
}

#[test]
fn markdown_shows_the_same_as_html() {
    let many: String = (0..700)
        .map(|i| format!("Line {i}\n\n> q\n>\n> r\n\n"))
        .collect();
    let paragraphs: String = (0..1205).map(|i| format!("> 1. {i}\n\n")).collect();
    for text in [
        "",
        "Hello *you* and _me_, **a** `b` ~~c~~ $5 and $6 \\* a\\",
        "1. one\n2) two\n- three\n+ four\n* five\n# six\n12.5 a) b.",
        "Title\n=====\n\nTitle\n---\n\n---\n***\n___\n\n- - -",
        "    code\n\tcode\n```\nfence\n```\n~~~\nfence\n~~~\n$$\nmath\n$$",
        "a | b\n--|--\n1 | 2\n\n| a |\n|---|\n| b |\n:--\n:-:",
        "<b>x</b> <!-- y --> &amp; &#42; <script>\n<div>\n</div>\n<https://x.bg/a_b*c?x=1&y=2>",
        "www.x.bg WWW.x.bg http:x xmpp:a a@b.bg.c_ mailto:a@x.bg ftp://x.bg",
        "[a](https://evil.com) ![b](c) [d]: https://x.bg\n[d]\n[^1] [^1]: note\n[ ] [x]",
        "[https://x.bg/a](https://y.bg/b) https://x.bg/)>]\\(\n!https://x.bg",
        "> a\n>> b\nc\n> d\n\ne\n>>> f\n> g\n> > h\n>\n> > i",
        "> > a\n> - b\n> 1. c\n> # d\n>     e",
        "+++\na\n+++\n\n---\na: b\n---\n: c\nimport x\n{a}",
        "a \u{b} c\u{a0}\n\u{2028}d\n\u{feff}\n\n\u{feff}\n\u{feff}- e\n\u{200b}x",
        &many,
        &paragraphs,
    ] {
        let body = RichBody::from_plain(text);
        let markdown = body.markdown(None);
        assert_eq!(markdown_as_html(&markdown), body.html(None), "{markdown}");
    }

    // Characters that never show but would hide a mark from the escaping.
    let odd = RichBody::from_plain("\u{feff}- a\r# b").markdown(None);
    assert_eq!(markdown_as_html(&odd), "<p>- a # b</p>");

    let html = "<p>1. <b>- a</b> <i># b</i> <b><i>*c*</i></b>d<b>e</b></p><hr>\
        <p><a href=\"https://x.bg/a_(b)?c=&quot;&lt;d&gt;\\\"><b>bold</b> link</a></p>\
        <blockquote><p>q</p><hr><p>r</p><hr><hr></blockquote><hr>\
        <p><b>1</b>. x</p><p><b> - </b>y</p>";
    let body = RichBody::new(converted_lines(&html2text::convert(html)));
    let markdown = body.markdown(None);
    assert_eq!(markdown_as_html(&markdown), body.html(None), "{markdown}");
}

#[test]
fn folded_quotes_are_the_same_in_markdown() {
    let quote: String = (1..=30).map(|i| format!("> line {i}\n")).collect();
    let body = RichBody::from_plain(&format!("Hi\n{quote}\nmine\n"));
    for open in [HashSet::new(), HashSet::from([0])] {
        let markdown = body.markdown(Some(&open));
        assert_eq!(markdown_as_html(&markdown), body.html(Some(&open)));
    }
}

#[test]
fn only_very_long_text_is_html() {
    let is_markdown = |text: &str| {
        let body = RichBody::from_plain(text);
        !body.is_long()
    };
    assert!(is_markdown(&"word ".repeat(90_000)));
    assert!(!is_markdown(&"word ".repeat(110_000)));
}

#[test]
fn find_searches_what_shows() {
    let quote: String = (1..=30).map(|i| format!("> line {i}\n")).collect();
    let text = format!("Item    Qty\n\n\u{200b} x.bg<https://x.bg>  line\n{quote}\nmine\n");
    let body = RichBody::from_plain(&text);
    let search = body.search_text();
    assert!(
        search
            .text
            .starts_with("Item    Qty\n\u{200b} x.bg  line\nline 1\n")
    );
    assert!(search.text.ends_with("line 30\nmine"));

    // As `TextView` renders it: no-break spaces, marks and breaks of its own.
    let rendered = |open: &HashSet<usize>| {
        let mut hidden = 0..0;
        if !open.contains(&0) {
            hidden = 6..31;
        }
        let lines: String = (1..=30)
            .filter(|i| !hidden.contains(i))
            .map(|i| format!("line {i}\n"))
            .collect();
        let (shown, after) = lines.split_at(lines.find("line 6").unwrap_or(lines.len()));
        let link = if hidden.is_empty() {
            "▾ Hide 25 lines"
        } else {
            "▸ Show 25 more lines"
        };
        format!(
            "Item\u{a0}\u{a0}\u{a0} Qty\u{200b}\n\u{200b} x.bg\u{a0} line\u{200b}\n\
             {}\u{200b}\n{link}\u{200b}\n{after}\n\nmine\n",
            shown.trim_end()
        )
    };
    let places = |query: &str, open: &HashSet<usize>| -> Vec<Option<String>> {
        let found = crate::mail::find::find_matches_in_text(&search.text, query);
        let rendered = rendered(open);
        body.rendered_ranges(&search, &found, open, &rendered)
            .into_iter()
            .map(|range| range.map(|range| rendered[range.start..].chars().take(9).collect()))
            .collect()
    };
    let (folded, open) = (HashSet::new(), HashSet::from([0]));
    let some = |s: &str| Some(s.to_string());
    assert_eq!(
        places("m    q", &folded),
        [some("m\u{a0}\u{a0}\u{a0} Qty\u{200b}")]
    );
    assert_eq!(places("MINE", &folded), []);
    assert_eq!(places("mine", &folded), [some("mine\n")]);
    // Spaces at the start of a line.
    let indented = RichBody::from_plain("one\n\n    two\n");
    let spaces = indented.rendered_ranges(
        &indented.search_text(),
        std::slice::from_ref(&(4..8)),
        &folded,
        "one\u{200b}\n\u{a0}\u{a0}\u{a0} two\n",
    );
    assert_eq!(spaces, [Some(7..14)]);
    // The link's own "lines" are no match.
    let lines = places("line", &folded);
    assert_eq!(lines.len(), 31);
    assert_eq!(lines[0], some("line\u{200b}\nlin"));
    assert_eq!(lines[5], some("line 5\u{200b}\n▸"));
    assert!(lines[6..].iter().all(Option::is_none));
    let lines = places("line", &open);
    assert_eq!(
        (&lines[6], &lines[30]),
        (&some("line 6\nli"), &some("line 30\n\n"))
    );
}
