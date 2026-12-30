//! Web and email addresses in plain text, as links.

use super::rich_text::Run;

/// Append `line` in the given style, with its web and email addresses as
/// links.
pub(super) fn linkify(line: &str, style: &Run, out: &mut Vec<Run>) {
    let mut push = |text: &str, link: Option<String>| {
        if !text.is_empty() {
            out.push(Run {
                text: text.to_string(),
                link,
                ..*style
            });
        }
    };
    let mut rest = line;
    loop {
        let link = match (find_url(rest), find_email(rest)) {
            (Some(url), Some(email)) if email.range.start < url.range.start => email,
            (Some(url), _) => url,
            (None, Some(email)) => email,
            (None, None) => break,
        };
        push(&rest[..link.range.start], None);
        push(link.text, Some(link.href));
        rest = &rest[link.range.end..];
    }
    push(rest, None);
}

/// A link found in plain text: what it replaces, shows and opens.
struct TextLink<'a> {
    range: std::ops::Range<usize>,
    text: &'a str,
    href: String,
}

/// Length of the link target `s` starts with, without trailing punctuation.
fn target_len(s: &str) -> usize {
    let end = s
        .find(|c: char| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '\''))
        .unwrap_or(s.len());
    s[..end]
        .trim_end_matches(['.', ',', ';', ':', ')', ']', '!', '?'])
        .len()
}

/// The first `http://` or `https://` URL in `s`, with the copy of itself or
/// the bare name (`x.bg<https://x.bg>`) that HTML turned into text often has.
fn find_url(s: &str) -> Option<TextLink<'_>> {
    let start = match (s.find("https://"), s.find("http://")) {
        (Some(a), Some(b)) => a.min(b),
        (a, b) => a.or(b)?,
    };
    let range = start..start + target_len(&s[start..]);
    let url = &s[range.clone()];
    let mut link = TextLink {
        range,
        text: url,
        href: url.to_string(),
    };
    if let Some(name) = s[..start].trim_end().strip_suffix(['<', '(', '['])
        && let Some((target, len)) = bracketed_url(&s[name.len()..])
        && same_link(last_word(name), target)
    {
        let end = name.trim_end().len();
        link.text = last_word(name);
        link.range = end - link.text.len()..name.len() + len;
    } else if let Some((target, len)) = bracketed_url(&s[link.range.end..])
        && same_link(url, target)
    {
        link.range.end += len;
    }
    Some(link)
}

/// The URL in brackets `s` starts with, and the length up to the closing one.
fn bracketed_url(s: &str) -> Option<(&str, usize)> {
    let open = s.trim_start();
    let close = match open.chars().next()? {
        '<' => '>',
        '(' => ')',
        '[' => ']',
        _ => return None,
    };
    let url = open[1..].trim_start();
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return None;
    }
    let (url, rest) = url.split_at(target_len(url));
    let rest = rest.trim_start().strip_prefix(close)?;
    Some((url, s.len() - rest.len()))
}

/// The end of `s` that could be a link's text, up to a space or bracket.
fn last_word(s: &str) -> &str {
    s.trim_end()
        .rsplit(|c: char| c.is_whitespace() || "<>()[]\"'".contains(c))
        .next()
        .unwrap_or_default()
}

/// Whether `text` says all there is to know about the link to `url`: it may
/// lack the scheme or a final `/`, and the host's case doesn't matter.
fn same_link(text: &str, url: &str) -> bool {
    let Some((scheme, target)) = url.split_once("://") else {
        return false;
    };
    let text = match text.split_once("://") {
        Some((s, text)) if s == scheme => text,
        _ => text,
    };
    let split = |s: &'_ str| s.find(['/', '?', '#']).unwrap_or(s.len());
    let trim = |s| str::strip_suffix(s, '/').unwrap_or(s);
    let (text, target) = (trim(text), trim(target));
    let (host, path) = text.split_at(split(text));
    let (target_host, target_path) = target.split_at(split(target));
    !host.is_empty() && host.eq_ignore_ascii_case(target_host) && path == target_path
}

/// Whether `next` starts with the copy of the link `line` ends with.
pub(super) fn continues_link(line: &str, next: &str) -> bool {
    bracketed_url(next).is_some_and(|(url, _)| same_link(last_word(line), url))
}

const MAILTO: &str = "mailto:";

/// The first email address in `s`, with the `mailto:` before it and the
/// parameters after that, or the copies of itself some clients add.
fn find_email(s: &str) -> Option<TextLink<'_>> {
    let address = s.match_indices('@').find_map(|(at, _)| address_at(s, at))?;
    let text = &s[address.clone()];
    let scheme = address.start.checked_sub(MAILTO.len()).filter(|&start| {
        s.get(start..address.start)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case(MAILTO))
    });
    if let Some(start) = scheme {
        let mut end = address.end;
        if s[end..].starts_with('?') {
            end += target_len(&s[end..]);
        }
        return Some(TextLink {
            range: start..end,
            text: &s[start..end],
            href: format!("{MAILTO}{}", &s[address.start..end]),
        });
    }
    let end = address.end + repeated_address_len(&s[address.end..], text);
    Some(TextLink {
        range: address.start..end,
        text,
        href: format!("{MAILTO}{text}"),
    })
}

/// The address around the `@` at `at`. Its domain needs a dot and a last
/// part in letters, unlike a `cid:image001.jpg@01DB35B6.3299C5A0`.
fn address_at(s: &str, at: usize) -> Option<std::ops::Range<usize>> {
    let local = |c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-');
    let start = s[..at].trim_end_matches(local).len();
    let start = at - s[start..at].trim_start_matches(['.', '%', '-']).len();
    let after = &s[at + 1..];
    let domain = after
        .find(|c: char| !(c.is_alphanumeric() || matches!(c, '.' | '-')))
        .map_or(after, |end| &after[..end])
        .trim_end_matches(['.', '-']);
    let (name, last) = domain.rsplit_once('.')?;
    let valid = start < at
        && !name.is_empty()
        && !name.starts_with(['.', '-'])
        && last.chars().count() >= 2
        && last.chars().all(char::is_alphabetic);
    valid.then_some(start..at + 1 + domain.len())
}

/// Whether `s` starts with `prefix`, ignoring ASCII case.
fn starts_with_ignore_case(s: &str, prefix: &str) -> bool {
    s.get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
}

/// Whether `next` goes on with the copies of the address `line` ends with
/// (see `repeated_address_len`): `a@b.c<mailto:a@b.c`, then
/// `<mailto:a@b.c>>`. Clients wrap a quoted line there, and may quote the
/// rest at another level.
pub(super) fn continues_address(line: &str, next: &str) -> bool {
    let Some(target) = next.trim_start().strip_prefix('<') else {
        return false;
    };
    if !starts_with_ignore_case(target, MAILTO) {
        return false;
    }
    let target = &target[MAILTO.len()..];
    let last = |s: &str| {
        let at = s.rfind('@')?;
        address_at(s, at).filter(|address| address.end == s.len())
    };
    let line = line.trim_end().trim_end_matches('>');
    last(line).is_some_and(|address| {
        let first = target.find('@').and_then(|at| address_at(target, at));
        first.is_some_and(|first| {
            first.start == 0 && target[first].eq_ignore_ascii_case(&line[address])
        })
    })
}

/// Length of the copies of `address` at the start of `s`, as Outlook writes
/// a linked address, again with each reply:
/// `a@b.c<mailto:a@b.c<mailto:a@b.c%3cmailto:a@b.c>>`, maybe with spaces
/// between them. 0 unless all of it is the same address: text and target
/// that differ must both stay visible.
fn repeated_address_len(s: &str, address: &str) -> usize {
    let copy = |s: &str| {
        (starts_with_ignore_case(s, MAILTO) && starts_with_ignore_case(&s[MAILTO.len()..], address))
            .then_some(MAILTO.len() + address.len())
    };
    let mut rest = s;
    let mut open = 0;
    loop {
        let mut next = rest.trim_start();
        while let Some(after) = next.strip_prefix("%20").filter(|_| open > 0) {
            next = after.trim_start();
        }
        if let Some(len) = next.strip_prefix('<').and_then(copy) {
            open += 1;
            rest = &next[1 + len..];
        } else if open > 0 && next.starts_with('>') {
            open -= 1;
            rest = &next[1..];
        } else if open > 0
            && starts_with_ignore_case(next, "%3c")
            && let Some(len) = copy(&next[3..])
        {
            rest = &next[3 + len..];
        } else {
            break;
        }
    }
    if open == 0 { s.len() - rest.len() } else { 0 }
}
