//! Runs the text functions over awkward Unicode, which slicing at the wrong
//! byte would panic on: wide and combined characters, ones whose lowercase is
//! longer, prefixes, entities, links. Only "doesn't panic" and "carets land on
//! a character boundary" are checked. Whole messages made of the same
//! pieces go through what showing a message runs.

const NASTY: &[&str] = &[
    "Среща",
    "İstanbul",
    "ǅemal",
    "ß",
    "ﬃ",
    "K",
    "Ω",
    "e\u{301}",
    "👨‍👩‍👧",
    "🇧🇬",
    "\u{200b}",
    "日本語",
    "Re:",
    "AW:",
    "Отг:",
    "回复：",
    "<",
    ">",
    "&",
    "&#x1F600;",
    "&amp;",
    ";",
    "\"",
    "'",
    "=",
    "=C3=A4",
    "http://",
    "https://ä.bg/ж",
    "mailto:",
    "+359 2 123 4567",
    "tag:",
    "from:",
    "-",
    "+",
    ",",
    " ",
    "\n",
    "\r\n",
    ".",
    "*",
    "?",
    "[2]",
    "(",
    ")",
    "@",
    "x@y.z",
    "Ä <ä@ö.de>",
    "\t",
    "<b>",
    "</b>",
    "<!--",
    "-->",
];

/// Each piece alone, and each pair joined and spaced.
fn strings() -> Vec<String> {
    let mut out: Vec<String> = NASTY.iter().map(|s| s.to_string()).collect();
    for a in NASTY {
        for b in NASTY {
            out.push(format!("{a}{b}"));
            out.push(format!("{a} {b}{a}"));
        }
    }
    out
}

fn boundaries(s: &str) -> Vec<usize> {
    (0..=s.len()).filter(|&i| s.is_char_boundary(i)).collect()
}

#[::core::prelude::v1::test]
fn text_functions_survive_unicode() {
    let tags: Vec<String> = ["inbox", "ärger", "日本", "İ"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    for s in &strings() {
        for q in NASTY {
            let _ = crate::mail::find::find_matches_in_text(s, q);
            let _ = crate::mail::find::highlight_html_matches(s, q, Some(0));
            let _ = crate::mail::find::highlight_html_matches(
                &format!("<p title=\"{q}\">{s}</p>"),
                q,
                None,
            );
        }
        let _ = crate::mail::subject::base_subject(s);
        let _ = crate::mail::subject::subject_changed(s, "Re: x");
        let _ = crate::mail::compose::re_subject(s);
        let _ = crate::mail::compose::fwd_subject(s);
        let _ = crate::mail::compose::eml_name(s);
        let _ = crate::mail::compose::quote(s);
        let _ = crate::mail::compose::address_of(s);
        let _ =
            crate::mail::compose::mailto_draft(&format!("mailto:{s}?subject=%{s}&{s}&body={s}%"));
        let _ = crate::mail::compose::signature_block(s);
        let _ = crate::mail::compose::quoted_part(s);
        let _ = crate::mail::compose::insert_signature(s, "-- \nä", "ж");
        let _ = crate::mail::compose::swap_signature(s, "ä", "ö", "");
        let _ = crate::mail::compose::choose_from(s, s, &["ä@x.bg".into()]);
        let _ = crate::mail::attachments::safe_name(&s.repeat(40));
        let _ = crate::mail::attachments::split_name_ext(s);
        let _ = crate::mail::attachments::attachment_kind(s, s);
        let _ = crate::mail::attachments::attachment_icon(s, s);
        let _ = crate::mail::html2text::convert(s);
        let _ = crate::mail::html2text::short_target(s);
        let _ = crate::mail::html2text::shows_target(s, s);
        let _ = crate::mail::message::plain_text_to_rich_html(s);
        let quoted = format!("Hi\n{}", format!("> {s}\n").repeat(30));
        let _ = crate::mail::message::RichBody::from_plain(&quoted)
            .markdown(Some(&std::collections::HashSet::new()));
        let history = format!(
            "Hi\nFrom: {s}\nSent: x\nTo: y\n{}",
            format!("{s}\n").repeat(30)
        );
        let raw = format!("Subject: x\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{history}");
        let _ = crate::mail::message::parse_rfc822(raw.as_bytes(), s.into());
        let _ = crate::mail::tag_complete::bare_address(s);
        let _ = crate::mail::tag_complete::toggle_remove_tag_token(s, "ä");
        let _ = crate::mail::tag_complete::complete_query_tags(s, &tags);
        let _ = crate::mail::calendar::events(
            format!(
                "BEGIN:VCALENDAR\nBEGIN:VEVENT\nSUMMARY:{s}\nLOCATION:{s}\nDTSTART:2026{s}\n\
                 RRULE:FREQ=WEEKLY;BYDAY={s};UNTIL={s}\nDESCRIPTION:{s}\nEND:VEVENT\nEND:VCALENDAR"
            )
            .as_bytes(),
        );
        // A whole message built from it, through what showing one runs
        // (unguarded: the guard would hide a panic).
        let raw = format!(
            "From: {s} <{s}@x.bg>\r\nTo: {s}, \"{s}\" <a@b>\r\nCc: {s}\r\nSubject: {s}\r\n\
             Date: {s}\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"{s}\"\r\n\r\n\
             --{s}\r\nContent-Type: text/html; charset={s}\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n\
             <p>{s}</p><a href=\"{s}\">{s}</a><img src=\"cid:{s}\">\r\n\
             --{s}\r\nContent-Type: text/plain\r\nContent-Transfer-Encoding: base64\r\n\r\n{s}\r\n\
             --{s}\r\nContent-Type: text/calendar; method=REQUEST\r\n\
             Content-Disposition: attachment; filename=\"{s}.ics\"\r\n\r\n\
             BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nSUMMARY:{s}\r\nDTSTART:{s}\r\nDURATION:{s}\r\n\
             ORGANIZER;CN={s}:mailto:{s}\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n--{s}--\r\n"
        );
        let _ = crate::mail::message::parse_rfc822_unguarded(raw.as_bytes(), String::new());
        for c in boundaries(s) {
            let _ = crate::mail::addresses::active_address_token(s, c);
            let (t, k) = crate::mail::addresses::accept_address_completion(s, c, "Ä <ä@x.bg>");
            assert!(t.is_char_boundary(k), "{s:?} at {c}");
            let comp = crate::mail::tag_complete::complete_tag_edit(s, c, &tags, &tags[..1]);
            for tag in comp.candidates.iter().chain(&tags) {
                let (t, k) = crate::mail::tag_complete::accept_tag_edit(s, &comp, tag);
                assert!(t.is_char_boundary(k), "{s:?} at {c}");
                let (t, k) = crate::mail::tag_complete::preview_tag_edit(s, &comp, tag);
                assert!(t.is_char_boundary(k), "{s:?} at {c}");
            }
            if let Some(term) = crate::mail::tag_complete::query_tag_term(s, c) {
                let (t, k) = crate::mail::tag_complete::accept_query_tag(s, &term, "ärger");
                assert!(t.is_char_boundary(k), "{s:?} at {c}");
                let (t, k) = crate::mail::tag_complete::preview_query_tag(s, &term, "日本");
                assert!(t.is_char_boundary(k), "{s:?} at {c}");
            }
        }
    }
}
