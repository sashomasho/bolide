//! Whether a message's subject says something its thread's doesn't, past the
//! reply/forward prefixes and bracketed tags mail clients, lists and spam
//! filters put in front ("Re: [list] X", "[list] Re: X", "Fwd: [SPAM]FW: X").

/// Reply/forward prefixes, lower-cased: Re, Fw/Fwd, AW/WG German, SV Nordic,
/// VS Finnish, TR French, RIF/R Italian, ODP Polish, Antw Dutch, Отг/Отн/Пр
/// Bulgarian, Ответ/Пересл Russian, 回复/转发 Chinese.
const PREFIXES: &[&str] = &[
    "re",
    "fw",
    "fwd",
    "aw",
    "wg",
    "sv",
    "vs",
    "tr",
    "rif",
    "r",
    "odp",
    "antw",
    "отг",
    "отн",
    "пр",
    "ответ",
    "пересл",
    "回复",
    "转发",
];

/// `s` after one leading prefix word with its colon ("Re:", "Re[2]:", "AW :").
fn strip_prefix_word(s: &str) -> Option<&str> {
    let word_end = s.find(|c: char| !c.is_alphabetic()).unwrap_or(s.len());
    if !PREFIXES.contains(&s[..word_end].to_lowercase().as_str()) {
        return None;
    }
    let mut rest = s[word_end..].trim_start();
    // A count: "Re[2]:", "Re(2):".
    for (open, close) in [('[', ']'), ('(', ')')] {
        if let Some(inner) = rest.strip_prefix(open) {
            let end = inner.find(close)?;
            if !inner[..end].chars().all(|c| c.is_ascii_digit()) {
                return None;
            }
            rest = inner[end + 1..].trim_start();
        }
    }
    rest.strip_prefix(':').or_else(|| rest.strip_prefix('：'))
}

/// `s` after one leading bracketed tag ("[list]", "[--SPAM--]").
fn strip_tag(s: &str) -> Option<&str> {
    let inner = s.strip_prefix('[')?;
    let end = inner.find(']')?;
    Some(&inner[end + 1..])
}

/// A subject without its leading prefixes and tags (any order, repeated),
/// whitespace-collapsed and lower-cased.
pub fn base_subject(s: &str) -> String {
    let mut t = s.trim_start();
    while let Some(rest) = strip_prefix_word(t).or_else(|| strip_tag(t)) {
        t = rest.trim_start();
    }
    t.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Whether `msg` (a message's subject) changed from `thread` (its thread's).
pub fn subject_changed(msg: &str, thread: &str) -> bool {
    !msg.trim().is_empty() && base_subject(msg) != base_subject(thread)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn prefixes_and_tags_in_any_order_are_not_a_change() {
        let thread = "[ОПУ2-К4 Родители] Коледен базар - 18.12";
        for msg in [
            "Re: [ОПУ2-К4 Родители] Коледен базар - 18.12",
            "[ОПУ2-К4 Родители] Re: Коледен базар - 18.12",
            "RE: FW: [ОПУ2-К4 Родители]  Коледен  базар - 18.12",
            "Отг: Re[2]: [ОПУ2-К4 Родители] коледен базар - 18.12",
            "AW : Re(3): Коледен базар - 18.12",
            "Fwd: [--SPAM--]FWD: Коледен базар - 18.12",
            "回复：Коледен базар - 18.12",
            "",
        ] {
            assert!(!subject_changed(msg, thread), "{msg:?}");
        }
    }

    #[::core::prelude::v1::test]
    fn a_new_topic_is_a_change() {
        let thread = "Re: Lunch";
        assert!(subject_changed("Re: Lunch (was: Dinner)", thread));
        assert!(subject_changed("Dinner", thread));
        // Words that only start like a prefix stay.
        assert!(subject_changed("Report: Lunch", thread));
        assert!(subject_changed("Re[x]: Lunch", thread));
        assert_eq!(base_subject("Response time"), "response time");
        assert_eq!(base_subject("[unclosed Lunch"), "[unclosed lunch");
    }
}
