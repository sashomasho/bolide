//! Smart-case in-thread search and safe HTML text-node highlighting.
//!
//! Used by both plain-text (`StyledText`) and HTML (`BlitzMailView`) messages
//! so `/` find-in-thread works uniformly across every email in a thread.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

/// Smart-case check: case-sensitive if `query` contains any uppercase character,
/// case-insensitive otherwise (matching Vim / ripgrep / `notmuch-tauri`).
pub fn is_case_sensitive(query: &str) -> bool {
    query.chars().any(char::is_uppercase)
}

/// Find all non-overlapping byte-range matches of `query` in `text` using
/// smart-case matching (Unicode-safe, including Cyrillic and accented scripts).
pub fn find_matches_in_text(text: &str, query: &str) -> Vec<Range<usize>> {
    if query.is_empty() || text.is_empty() {
        return Vec::new();
    }

    if is_case_sensitive(query) {
        return text
            .match_indices(query)
            .map(|(start, m)| start..start + m.len())
            .collect();
    }

    // Build a lowercased copy of `text` alongside a map from every byte index
    // in the lowercased string back to its original byte index in `text`.
    let needle = query.to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }

    let mut lowered = String::with_capacity(text.len());
    // `lower_to_orig[i]` stores the original byte offset of the char that
    // produced lowered byte `i`. Trailing sentinel stores `text.len()`.
    let mut lower_to_orig: Vec<usize> = Vec::with_capacity(text.len() + 1);
    for (orig_byte, ch) in text.char_indices() {
        for lc in ch.to_lowercase() {
            let mut buf = [0u8; 4];
            let encoded = lc.encode_utf8(&mut buf);
            lowered.push_str(encoded);
            for _ in 0..encoded.len() {
                lower_to_orig.push(orig_byte);
            }
        }
    }
    lower_to_orig.push(text.len());

    let mut out = Vec::new();
    let mut search_from = 0;
    while search_from < lowered.len() {
        let Some(rel) = lowered[search_from..].find(&needle) else {
            break;
        };
        let match_start_l = search_from + rel;
        let match_end_l = match_start_l + needle.len();
        let orig_start = lower_to_orig[match_start_l];
        let orig_end = lower_to_orig[match_end_l];
        if orig_end > orig_start {
            out.push(orig_start..orig_end);
        }
        search_from = match_end_l;
    }
    out
}

/// Count smart-case matches of `query` in `text`.
pub fn count_matches_in_text(text: &str, query: &str) -> usize {
    find_matches_in_text(text, query).len()
}

/// Byte ranges of a query's matches, shared with the renderer.
pub type Matches = Rc<[Range<usize>]>;

/// A query and where it matches. The default, an empty query, matches nothing.
#[derive(Default)]
struct QueryMatch {
    query: String,
    matches: Matches,
}

/// The matches of the last query in a text that never changes, so rendering
/// doesn't search it again each frame.
#[derive(Default)]
pub struct MatchCache(RefCell<QueryMatch>);

impl MatchCache {
    /// `find_matches_in_text(text, query)`; `text` must be the same each call.
    pub fn matches(&self, text: &str, query: &str) -> Matches {
        let mut last = self.0.borrow_mut();
        if last.query != query {
            *last = QueryMatch {
                query: query.to_string(),
                matches: find_matches_in_text(text, query).into(),
            };
        }
        Rc::clone(&last.matches)
    }
}

/// Highlight all visible text-node matches of `query` inside `html` by wrapping
/// them in `<mark class="gpui-find">` (and `gpui-find-cur` for the single match
/// at `active_match`, if any).
///
/// Leaves tags, attributes, comments, doctypes, and `<script>` / `<style>` /
/// `<title>` / `<head>` blocks untouched. Returns `(highlighted_html, match_count)`.
pub fn highlight_html_matches(
    html: &str,
    query: &str,
    active_match: Option<usize>,
) -> (String, usize) {
    if query.is_empty() || html.is_empty() {
        return (html.to_string(), 0);
    }

    let bytes = html.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(html.len() + 128);
    let mut i = 0;
    let mut match_count = 0usize;
    let mut skip_tag: Option<&'static str> = None;

    while i < len {
        if bytes[i] == b'<' {
            let start = i;
            if html[i..].starts_with("<!--") {
                i = match html[i + 4..].find("-->") {
                    Some(rel) => i + 4 + rel + 3,
                    None => len,
                };
                out.push_str(&html[start..i]);
                continue;
            }
            if html[i..].starts_with("<![CDATA[") {
                i = match html[i + 9..].find("]]>") {
                    Some(rel) => i + 9 + rel + 3,
                    None => len,
                };
                out.push_str(&html[start..i]);
                continue;
            }

            // Advance to matching `>`, respecting quoted attribute values.
            i += 1;
            let mut quote: Option<u8> = None;
            while i < len {
                let b = bytes[i];
                if let Some(q) = quote {
                    if b == q {
                        quote = None;
                    }
                } else if b == b'"' || b == b'\'' {
                    quote = Some(b);
                } else if b == b'>' {
                    i += 1;
                    break;
                }
                i += 1;
            }

            let tag_slice = &html[start..i];
            out.push_str(tag_slice);

            // Track entering/leaving raw/non-body sections.
            if let Some((is_close, name_lower, self_closing)) = parse_tag_header(tag_slice) {
                if let Some(active_skip) = skip_tag {
                    if is_close && name_lower == active_skip {
                        skip_tag = None;
                    }
                } else if !is_close && !self_closing {
                    skip_tag = match name_lower.as_str() {
                        "script" => Some("script"),
                        "style" => Some("style"),
                        "title" => Some("title"),
                        "head" => Some("head"),
                        "noscript" => Some("noscript"),
                        _ => None,
                    };
                }
            }
            continue;
        }

        // Visible (or skipped-element) text run up to the next `<`.
        let start = i;
        while i < len && bytes[i] != b'<' {
            i += 1;
        }
        let text_raw = &html[start..i];
        if skip_tag.is_some() || text_raw.trim().is_empty() {
            out.push_str(text_raw);
            continue;
        }

        let decoded = decode_basic_entities(text_raw);
        let matches = find_matches_in_text(&decoded, query);
        if matches.is_empty() {
            out.push_str(text_raw);
            continue;
        }

        let mut last = 0;
        for range in matches {
            push_escaped_html(&mut out, &decoded[last..range.start]);
            let is_cur = active_match == Some(match_count);
            if is_cur {
                out.push_str("<mark class=\"gpui-find gpui-find-cur\">");
            } else {
                out.push_str("<mark class=\"gpui-find\">");
            }
            push_escaped_html(&mut out, &decoded[range.clone()]);
            out.push_str("</mark>");
            match_count += 1;
            last = range.end;
        }
        push_escaped_html(&mut out, &decoded[last..]);
    }

    (out, match_count)
}

fn parse_tag_header(tag: &str) -> Option<(bool, String, bool)> {
    let inner = tag.strip_prefix('<')?.strip_suffix('>')?.trim();
    if inner.is_empty() || inner.starts_with('!') || inner.starts_with('?') {
        return None;
    }
    let self_closing = inner.ends_with('/');
    let (is_close, rest) = if let Some(r) = inner.strip_prefix('/') {
        (true, r.trim_start())
    } else {
        (false, inner)
    };
    let name: String = rest
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == ':')
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if name.is_empty() {
        None
    } else {
        Some((is_close, name, self_closing))
    }
}

fn decode_basic_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';').filter(|&s| s <= 12) {
            let entity = &after[..semi];
            if let Some(decoded) = decode_entity(entity) {
                out.push_str(&decoded);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn decode_entity(entity: &str) -> Option<String> {
    match entity {
        "amp" => Some("&".to_string()),
        "lt" => Some("<".to_string()),
        "gt" => Some(">".to_string()),
        "quot" => Some("\"".to_string()),
        "apos" => Some("'".to_string()),
        "nbsp" => Some("\u{00A0}".to_string()),
        _ if entity.starts_with('#') => {
            let body = &entity[1..];
            let code = if let Some(hex) = body.strip_prefix('x').or_else(|| body.strip_prefix('X'))
            {
                u32::from_str_radix(hex, 16).ok()?
            } else {
                body.parse::<u32>().ok()?
            };
            char::from_u32(code).map(|c| c.to_string())
        }
        _ => None,
    }
}

fn push_escaped_html(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smart_case_and_unicode_cyrillic_matching() {
        // Lowercase query -> case-insensitive (including Cyrillic).
        let text = "Общинският съвет одобри ЕВРО и евро субсидии";
        let hits = find_matches_in_text(text, "евро");
        assert_eq!(hits.len(), 2);
        assert_eq!(&text[hits[0].clone()], "ЕВРО");
        assert_eq!(&text[hits[1].clone()], "евро");

        // Query with uppercase -> case-sensitive.
        let exact = find_matches_in_text(text, "ЕВРО");
        assert_eq!(exact.len(), 1);
        assert_eq!(&text[exact[0].clone()], "ЕВРО");
    }

    #[test]
    fn match_cache_searches_again_only_for_another_query() {
        let text = "Hello hello world";
        let cache = MatchCache::default();
        let first = cache.matches(text, "hello");
        assert_eq!(*first, [0..5, 6..11]);
        assert!(Rc::ptr_eq(&first, &cache.matches(text, "hello")));
        assert_eq!(cache.matches(text, "Hello").len(), 1);
        assert!(cache.matches(text, "").is_empty());
    }

    #[test]
    fn html_highlighting_skips_tags_styles_and_marks_active() {
        let html = r#"<html><head><title>Foo</title><style>.foo { color: red; }</style></head><body><p class="foo">Hello foo &amp; Foo!</p><script>const foo = 1;</script></body></html>"#;
        let (out, count) = highlight_html_matches(html, "foo", Some(1));
        assert_eq!(count, 2);
        assert!(out.contains("<title>Foo</title>"));
        assert!(out.contains("<style>.foo { color: red; }</style>"));
        assert!(out.contains(r#"<p class="foo">"#));
        assert!(out.contains("<script>const foo = 1;</script>"));
        assert!(out.contains(
            r#"Hello <mark class="gpui-find">foo</mark> &amp; <mark class="gpui-find gpui-find-cur">Foo</mark>!"#
        ));
    }

    #[test]
    fn html_highlighting_matches_across_entities() {
        let html = "<p>R&amp;D team</p>";
        let (out, count) = highlight_html_matches(html, "r&d", Some(0));
        assert_eq!(count, 1);
        assert_eq!(
            out,
            r#"<p><mark class="gpui-find gpui-find-cur">R&amp;D</mark> team</p>"#
        );
    }
}
