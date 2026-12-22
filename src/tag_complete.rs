//! Pure tag-autocompletion helpers shared by the tag-edit prompt (`l`) and
//! search query bar (`/` / `Ctrl+l`).

use std::collections::HashSet;

/// Completion context for the word under the caret in a `+add -remove` edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagEditCompletion {
    /// Byte range (`start..end`) of the word under the caret, sign included.
    pub start: usize,
    pub end: usize,
    /// Leading sign typed on the current word: `"+"`, `"-"`, or `""`.
    pub sign: &'static str,
    /// Matching candidate tag names, prefix matches first then substring matches.
    pub candidates: Vec<String>,
}

/// Compute tag completions for the word under `caret_byte` in a `+foo -bar` edit.
///
/// - `-word` completes from `current_tags` (tags present on the target that can be removed).
/// - `+word` or bare `word` completes from `all_tags` excluding `current_tags`.
/// - Tags already named elsewhere in `value` are omitted.
/// - Prefix matches rank ahead of substring matches (case-insensitive).
pub fn complete_tag_edit(
    value: &str,
    caret_byte: usize,
    all_tags: &[String],
    current_tags: &[String],
) -> TagEditCompletion {
    let caret = clamp_char_boundary(value, caret_byte);
    let start = value[..caret]
        .rfind(char::is_whitespace)
        .map(|i| i + value[i..].chars().next().map_or(1, char::len_utf8))
        .unwrap_or(0);
    let end = value[caret..]
        .find(char::is_whitespace)
        .map(|i| caret + i)
        .unwrap_or(value.len());

    let word = &value[start..end];
    let (sign, stem_raw) = if let Some(rest) = word.strip_prefix('+') {
        ("+", rest)
    } else if let Some(rest) = word.strip_prefix('-') {
        ("-", rest)
    } else {
        ("", word)
    };
    let stem = stem_raw.to_lowercase();

    let mut named: HashSet<&str> = HashSet::new();
    for part in [&value[..start], &value[end..]] {
        for token in part.split_whitespace() {
            let bare = token
                .strip_prefix('+')
                .or_else(|| token.strip_prefix('-'))
                .unwrap_or(token);
            if !bare.is_empty() {
                named.insert(bare);
            }
        }
    }

    let current_set: HashSet<&str> = current_tags.iter().map(String::as_str).collect();
    let pool: Vec<&String> = if sign == "-" {
        current_tags
            .iter()
            .filter(|t| !named.contains(t.as_str()))
            .collect()
    } else {
        all_tags
            .iter()
            .filter(|t| !current_set.contains(t.as_str()) && !named.contains(t.as_str()))
            .collect()
    };

    let candidates = rank_tag_candidates(&stem, pool);
    TagEditCompletion {
        start,
        end,
        sign,
        candidates,
    }
}

/// Apply `tag` to `value` replacing `comp.start..comp.end` with `+{tag} ` or
/// `-{tag} `, returning `(new_value, new_caret_byte)`.
pub fn accept_tag_edit(value: &str, comp: &TagEditCompletion, tag: &str) -> (String, usize) {
    let prefix = if comp.sign == "-" { "-" } else { "+" };
    let insert = format!("{prefix}{tag} ");
    let tail = value[comp.end..].trim_start();
    let mut next = String::with_capacity(comp.start + insert.len() + tail.len());
    next.push_str(&value[..comp.start]);
    next.push_str(&insert);
    next.push_str(tail);
    let caret = comp.start + insert.len();
    (next, caret)
}

/// Put `+tag` / `-tag` in place of the word without accepting it (no space
/// after, the rest left as is): the text shown while walking suggestions.
/// Returns `(new_value, caret_byte_after_the_word)`.
pub fn preview_tag_edit(value: &str, comp: &TagEditCompletion, tag: &str) -> (String, usize) {
    let prefix = if comp.sign == "-" { "-" } else { "+" };
    let word = format!("{prefix}{tag}");
    let next = format!("{}{word}{}", &value[..comp.start], &value[comp.end..]);
    (next, comp.start + word.len())
}

/// Toggle a `-tag` removal token in a `+add -remove` input string.
pub fn toggle_remove_tag_token(value: &str, tag: &str) -> String {
    let target = format!("-{tag}");
    let mut words: Vec<&str> = value.split_whitespace().collect();
    if words.iter().any(|w| *w == target) {
        words.retain(|w| *w != target);
    } else {
        words.push(&target);
    }
    if words.is_empty() {
        String::new()
    } else {
        format!("{} ", words.join(" "))
    }
}

/// What a query term's value completes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryTermKind {
    /// `tag:` / `is:`: tag names.
    Tag,
    /// `from:` / `to:`: addresses.
    Address,
}

/// Completable `tag:` / `is:` / `from:` / `to:` term under the caret in a
/// notmuch search query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryTagTerm {
    pub kind: QueryTermKind,
    /// Byte range (`start..end`) of the whole term (`tag:in`, `-is:un`, etc.).
    pub start: usize,
    pub end: usize,
    /// Prefix before the tag name (`tag:`, `-tag:`, `+tag:`, `is:`, …).
    pub lead: String,
    /// Typed prefix after `lead` (with optional surrounding quotes stripped).
    pub stem: String,
}

fn is_query_break(c: char) -> bool {
    c.is_whitespace() || matches!(c, '(' | ')')
}

/// Inspect the query term under `caret_byte`; returns `Some` if it is a
/// `[-+]?(tag|is|from|to):...` term.
pub fn query_tag_term(value: &str, caret_byte: usize) -> Option<QueryTagTerm> {
    let caret = clamp_char_boundary(value, caret_byte);
    let start = value[..caret]
        .rfind(is_query_break)
        .map(|i| i + value[i..].chars().next().map_or(1, char::len_utf8))
        .unwrap_or(0);
    let end = value[caret..]
        .find(is_query_break)
        .map(|i| caret + i)
        .unwrap_or(value.len());

    let term = &value[start..end];
    let (sign_len, rest) = if term.starts_with('+') || term.starts_with('-') {
        (1, &term[1..])
    } else {
        (0, term)
    };
    let colon_rel = rest.find(':')?;
    let field = &rest[..colon_rel];
    let kind = if field.eq_ignore_ascii_case("tag") || field.eq_ignore_ascii_case("is") {
        QueryTermKind::Tag
    } else if field.eq_ignore_ascii_case("from") || field.eq_ignore_ascii_case("to") {
        QueryTermKind::Address
    } else {
        return None;
    };

    let lead_end = sign_len + colon_rel + 1;
    let lead = term[..lead_end].to_string();
    let raw_stem = &term[lead_end..];
    let stem = raw_stem
        .strip_prefix('"')
        .unwrap_or(raw_stem)
        .strip_suffix('"')
        .unwrap_or_else(|| raw_stem.strip_prefix('"').unwrap_or(raw_stem))
        .to_string();

    Some(QueryTagTerm {
        kind,
        start,
        end,
        lead,
        stem,
    })
}

/// The bare address of `Name <addr>` (or the whole string, trimmed).
pub fn bare_address(display: &str) -> &str {
    let display = display.trim();
    display
        .strip_suffix('>')
        .and_then(|s| s.rfind('<').map(|i| &s[i + 1..]))
        .filter(|a| !a.is_empty() && !a.contains(['<', '>']))
        .unwrap_or(display)
}

/// Rank all tags matching `stem` (prefix matches first, then substring matches).
pub fn complete_query_tags(stem: &str, all_tags: &[String]) -> Vec<String> {
    let needle = stem.to_lowercase();
    let pool: Vec<&String> = all_tags.iter().collect();
    rank_tag_candidates(&needle, pool)
}

/// Format `lead + tag`, quoting `tag` if it contains whitespace, parens, or `"`.
pub fn format_query_tag_term(lead: &str, tag: &str) -> String {
    if tag
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '(' | ')' | '"'))
    {
        format!("{lead}\"{}\"", tag.replace('"', "\"\""))
    } else {
        format!("{lead}{tag}")
    }
}

/// Put `tag` in place of `term` without accepting it (no space after, the
/// rest left as is): the text shown while walking suggestions. Returns
/// `(new_value, caret_byte_after_the_term)`.
pub fn preview_query_tag(value: &str, term: &QueryTagTerm, tag: &str) -> (String, usize) {
    let formatted = format_query_tag_term(&term.lead, tag);
    let next = format!("{}{formatted}{}", &value[..term.start], &value[term.end..]);
    (next, term.start + formatted.len())
}

/// Replace `term.start..term.end` in `value` with the accepted `tag`, returning
/// `(new_value, new_caret_byte)`.
pub fn accept_query_tag(value: &str, term: &QueryTagTerm, tag: &str) -> (String, usize) {
    let formatted = format_query_tag_term(&term.lead, tag);
    let tail = value[term.end..].trim_start_matches(' ');
    let trailing_space = if tail.starts_with(')') { "" } else { " " };
    let insert = format!("{formatted}{trailing_space}");
    let mut next = String::with_capacity(term.start + insert.len() + tail.len());
    next.push_str(&value[..term.start]);
    next.push_str(&insert);
    next.push_str(tail);
    let caret = term.start + insert.len();
    (next, caret)
}

fn rank_tag_candidates(needle_lower: &str, pool: Vec<&String>) -> Vec<String> {
    let mut prefix = Vec::new();
    let mut infix = Vec::new();
    for tag in pool {
        let lower = tag.to_lowercase();
        if lower.starts_with(needle_lower) {
            prefix.push(tag.clone());
        } else if !needle_lower.is_empty() && lower.contains(needle_lower) {
            infix.push(tag.clone());
        }
    }
    prefix.extend(infix);
    prefix
}

/// Count how many leading `candidates` fit comfortably within `max_lines` wrapped
/// rows of width `line_width_rem` (reserving room on the final line for a
/// `"+N more"` badge when not all candidates fit).
pub fn fit_tags_in_lines(candidates: &[String], max_lines: usize, line_width_rem: f32) -> usize {
    if candidates.is_empty() || max_lines == 0 {
        return 0;
    }
    const GAP_REM: f32 = 0.375;
    const MORE_BADGE_REM: f32 = 4.6;

    let chip_w = |tag: &str| -> f32 {
        // px_1p5 (0.75) + border_2 (0.25) + sign + characters (~0.48rem each)
        1.1 + (tag.chars().count() as f32 + 1.0) * 0.48
    };

    let fits_all = |count: usize, reserve_more: bool| -> bool {
        let mut line = 1usize;
        let mut used = 0.0f32;
        for tag in &candidates[..count] {
            let w = chip_w(tag);
            let add = if used == 0.0 { w } else { GAP_REM + w };
            if used > 0.0 && used + add > line_width_rem {
                line += 1;
                if line > max_lines {
                    return false;
                }
                used = w;
            } else {
                used += add;
            }
        }
        if reserve_more {
            let add = if used == 0.0 {
                MORE_BADGE_REM
            } else {
                GAP_REM + MORE_BADGE_REM
            };
            if used > 0.0 && used + add > line_width_rem {
                line += 1;
                if line > max_lines {
                    return false;
                }
            }
        }
        true
    };

    if fits_all(candidates.len(), false) {
        return candidates.len();
    }

    let mut best = 1usize;
    for count in 1..candidates.len() {
        if fits_all(count, true) {
            best = count;
        } else {
            break;
        }
    }
    best
}

fn clamp_char_boundary(s: &str, byte_idx: usize) -> usize {
    let mut idx = byte_idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[::core::prelude::v1::test]
    fn tag_edit_completes_add_and_remove_pools_separately() {
        let all = tags(&["alerts", "archive", "flagged", "inbox", "teams", "unread"]);
        let cur = tags(&["inbox", "unread"]);

        // Bare/plus word offers tags not already on target, prefix before infix.
        let c = complete_tag_edit("ar", 2, &all, &cur);
        assert_eq!(c.sign, "");
        assert_eq!(c.candidates, vec!["archive"]);

        // Substring match comes after prefix match.
        let c2 = complete_tag_edit("+a", 2, &all, &cur);
        assert_eq!(c2.candidates, vec!["alerts", "archive", "flagged", "teams"]);

        // Minus word offers only current tags (removable).
        let c3 = complete_tag_edit("-in", 3, &all, &cur);
        assert_eq!(c3.sign, "-");
        assert_eq!(c3.candidates, vec!["inbox"]);

        // Already-named tags elsewhere in the input are excluded.
        let c4 = complete_tag_edit("+teams +", 8, &all, &cur);
        assert!(!c4.candidates.contains(&"teams".to_string()));
        assert!(c4.candidates.contains(&"alerts".to_string()));
    }

    #[::core::prelude::v1::test]
    fn tag_edit_accept_replaces_word_under_caret_and_toggles_removals() {
        let all = tags(&["alerts", "teams"]);
        let cur = tags(&["inbox"]);

        let c = complete_tag_edit("+al -inbox", 3, &all, &cur);
        let (next, caret) = accept_tag_edit("+al -inbox", &c, "alerts");
        assert_eq!(next, "+alerts -inbox");
        assert_eq!(caret, "+alerts ".len());

        let c = complete_tag_edit("+al -inbox", 3, &all, &cur);
        let (shown, caret) = preview_tag_edit("+al -inbox", &c, "alerts");
        assert_eq!(shown, "+alerts -inbox");
        assert_eq!(caret, "+alerts".len());

        assert_eq!(toggle_remove_tag_token("", "inbox"), "-inbox ");
        assert_eq!(toggle_remove_tag_token("-inbox ", "inbox"), "");
        assert_eq!(
            toggle_remove_tag_token("+teams ", "inbox"),
            "+teams -inbox "
        );
    }

    #[::core::prelude::v1::test]
    fn query_tag_completion_handles_prefixes_parens_and_quoting() {
        let all = tags(&["inbox", "important", "my work", "unread"]);

        let term = query_tag_term("(tag:in", 7).expect("should detect tag: inside parens");
        assert_eq!(term.lead, "tag:");
        assert_eq!(term.stem, "in");
        assert_eq!(complete_query_tags(&term.stem, &all), vec!["inbox"]);

        let (next, caret) = accept_query_tag("(tag:in)", &term, "inbox");
        assert_eq!(next, "(tag:inbox)");
        assert_eq!(caret, "(tag:inbox".len());

        let term2 = query_tag_term("from:alice and -is:my", 21).expect("should detect -is:");
        assert_eq!(term2.lead, "-is:");
        let (next2, caret2) = accept_query_tag("from:alice and -is:my", &term2, "my work");
        assert_eq!(next2, "from:alice and -is:\"my work\" ");
        assert_eq!(caret2, next2.len());

        assert_eq!(term.kind, QueryTermKind::Tag);
        assert!(query_tag_term("date:1w..", 9).is_none());
    }

    #[::core::prelude::v1::test]
    fn query_address_terms_insert_the_bare_address() {
        let term = query_tag_term("tag:inbox -from:ali", 19).expect("should detect -from:");
        assert_eq!(term.kind, QueryTermKind::Address);
        assert_eq!(term.lead, "-from:");
        assert_eq!(term.stem, "ali");
        assert_eq!(
            query_tag_term("(to:\"bo", 8).map(|t| (t.kind, t.stem)),
            Some((QueryTermKind::Address, "bo".to_string()))
        );

        let addr = bare_address("Alice Smith <alice@example.org>");
        assert_eq!(addr, "alice@example.org");
        assert_eq!(bare_address(" bob@example.org "), "bob@example.org");
        let (next, caret) = accept_query_tag("tag:inbox -from:ali", &term, addr);
        assert_eq!(next, "tag:inbox -from:alice@example.org ");
        assert_eq!(caret, next.len());

        let term = query_tag_term("(tag:in) and x", 7).unwrap();
        let (shown, caret) = preview_query_tag("(tag:in) and x", &term, "my work");
        assert_eq!(shown, "(tag:\"my work\") and x");
        assert_eq!(caret, "(tag:\"my work\"".len());
    }

    #[::core::prelude::v1::test]
    fn fits_more_tags_across_three_lines_and_reserves_overflow_badge() {
        let many: Vec<String> = (0..30).map(|i| format!("tag{i:02}")).collect();
        let shown = fit_tags_in_lines(&many, 3, 31.5);
        assert!(
            shown >= 18 && shown < many.len(),
            "expected >18 tags across 3 lines, got {shown}"
        );

        let few = tags(&["inbox", "unread", "flagged"]);
        assert_eq!(fit_tags_in_lines(&few, 3, 31.5), 3);
    }
}
