//! A message's To / Cc as people: parsed from the header text, each with a
//! short label (the name, or the address when there is none) for the
//! thread view's recipient chips.

use std::sync::OnceLock;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recipient {
    /// The display name, cleaned (no quotes, no doubled spaces); `None` when
    /// absent or just the address again.
    pub name: Option<String>,
    pub address: String,
    /// What the chip shows: the name, the name and address when another
    /// recipient has the same name, or the address.
    pub label: String,
    /// One of the user's own addresses (notmuch `user.*_email`).
    pub mine: bool,
}

impl Recipient {
    /// `Name <address>` as shown, unquoted, or the address.
    pub fn full(&self) -> String {
        match &self.name {
            Some(name) => format!("{name} <{}>", self.address),
            None => self.address.clone(),
        }
    }

    /// `Name <address>`, quoted where the name needs it, or the address.
    pub fn mailbox(&self) -> String {
        let Some(name) = &self.name else {
            return self.address.clone();
        };
        let plain = name
            .chars()
            .all(|c| c.is_alphanumeric() || " .-_'!#$%&*+/=?^`{|}~".contains(c));
        // A dot is fine in most clients but not in RFC 5322's atom: quote it.
        if plain && !name.contains('.') {
            format!("{name} <{}>", self.address)
        } else {
            let escaped = name.replace('\\', "\\\\").replace('"', "\\\"");
            format!("\"{escaped}\" <{}>", self.address)
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Recipients {
    pub to: Vec<Recipient>,
    pub cc: Vec<Recipient>,
}

impl Recipients {
    pub fn parse(to: &str, cc: &str) -> Self {
        Self::parse_with(to, cc, &|a| my_addresses().iter().any(|m| m == a))
    }

    fn parse_with(to: &str, cc: &str, mine: &dyn Fn(&str) -> bool) -> Self {
        let mut r = Self {
            to: parse_list(to, mine),
            cc: parse_list(cc, mine),
        };
        // The same name for different addresses: show which is which.
        let all: Vec<&Recipient> = r.to.iter().chain(&r.cc).collect();
        let shared: Vec<String> = all
            .iter()
            .filter_map(|p| p.name.as_ref().map(|n| (n.to_lowercase(), &p.address)))
            .filter(|(n, a)| {
                all.iter().any(|q| {
                    q.name.as_ref().is_some_and(|m| m.to_lowercase() == *n) && q.address != **a
                })
            })
            .map(|(n, _)| n)
            .collect();
        for p in r.to.iter_mut().chain(r.cc.iter_mut()) {
            if p.name
                .as_ref()
                .is_some_and(|n| shared.contains(&n.to_lowercase()))
            {
                p.label = format!("{} ({})", p.label, p.address);
            }
        }
        r
    }

    /// The list as `Name <address>, …`, ready for a To field.
    pub fn joined(list: &[Recipient]) -> String {
        list.iter()
            .map(Recipient::mailbox)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

fn parse_list(raw: &str, mine: &dyn Fn(&str) -> bool) -> Vec<Recipient> {
    if raw.trim().is_empty() {
        return Vec::new();
    }
    let header = format!("To: {}\r\n\r\n", raw.replace(['\r', '\n'], " "));
    let parsed = crate::mail::message::parse_headers(header.as_bytes());
    let Some(list) = parsed
        .as_ref()
        .and_then(|m| m.to())
        .filter(|l| !l.is_empty())
    else {
        // Not parseable as addresses: keep the text whole.
        return vec![Recipient {
            name: None,
            address: raw.trim().to_string(),
            label: raw.trim().to_string(),
            mine: false,
        }];
    };
    let mut out = Vec::new();
    for a in list.mailboxes() {
        let address = a
            .address()
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let name = a
            .name()
            .map(clean_name)
            .filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case(&address));
        if address.is_empty() && name.is_none() {
            continue;
        }
        let label = name.clone().unwrap_or_else(|| address.clone());
        let is_mine = !address.is_empty() && mine(&address.to_lowercase());
        out.push(Recipient {
            name,
            address,
            label,
            mine: is_mine,
        });
    }
    out
}

/// No wrapping quotes, one space between words.
fn clean_name(name: &str) -> String {
    name.trim()
        .trim_matches(['"', '\''])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// The user's addresses, lower-cased, read from notmuch once.
fn my_addresses() -> &'static [String] {
    static MINE: OnceLock<Vec<String>> = OnceLock::new();
    MINE.get_or_init(|| crate::mail::addresses::my_addresses().unwrap_or_default())
}

/// How many of the chips (widths in order) fit in `avail` after the label:
/// all if they do, else as many as leave room for the "+N" badge (`badge(n)`
/// its width with `n` left out).
pub fn chips_that_fit(
    label: f32,
    chips: &[f32],
    badge: impl Fn(usize) -> f32,
    avail: f32,
) -> usize {
    if label + chips.iter().sum::<f32>() <= avail {
        return chips.len();
    }
    let mut used = label;
    let mut k = 0;
    while k < chips.len() && used + chips[k] + badge(chips.len() - k - 1) <= avail {
        used += chips[k];
        k += 1;
    }
    k
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(to: &str, cc: &str) -> Recipients {
        Recipients::parse_with(to, cc, &|a| a == "me@example.com")
    }

    #[::core::prelude::v1::test]
    fn names_are_cleaned_and_addresses_stand_in_for_missing_ones() {
        let r = parse(
            "Petar Georgiev <t@x.com>,  \"jdoe@corp.example\" <jdoe@corp.example>, bare@x.com, \"Elena K.  Dimitrova\" <g@x.com>",
            "",
        );
        let labels: Vec<&str> = r.to.iter().map(|p| p.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Petar Georgiev",
                "jdoe@corp.example",
                "bare@x.com",
                "Elena K. Dimitrova"
            ]
        );
        assert_eq!(r.to[1].name, None);
        assert_eq!(r.to[3].address, "g@x.com");
    }

    #[::core::prelude::v1::test]
    fn a_shared_name_shows_its_address() {
        let r = parse(
            "Ivan Petrov <ivan@a.com>",
            "ivan petrov <ivan@b.com>, Ana <ana@a.com>",
        );
        assert_eq!(r.to[0].label, "Ivan Petrov (ivan@a.com)");
        assert_eq!(r.cc[0].label, "ivan petrov (ivan@b.com)");
        assert_eq!(r.cc[1].label, "Ana");
    }

    #[::core::prelude::v1::test]
    fn the_users_own_address_is_marked() {
        let r = parse("A <a@x.com>", "Me <ME@example.com>");
        assert!(!r.to[0].mine);
        assert!(r.cc[0].mine);
    }

    #[::core::prelude::v1::test]
    fn mailboxes_quote_names_that_need_it() {
        let r = parse(
            "Ana Lee <a@x.com>, \"Lee, Ana\" <b@x.com>, \"G. K. Georgiev\" <c@x.com>, d@x.com",
            "",
        );
        assert_eq!(
            Recipients::joined(&r.to),
            "Ana Lee <a@x.com>, \"Lee, Ana\" <b@x.com>, \"G. K. Georgiev\" <c@x.com>, d@x.com"
        );
    }

    #[::core::prelude::v1::test]
    fn chips_leave_room_for_the_badge() {
        let badge = |_| 15.0;
        // All fit: no badge needed.
        assert_eq!(chips_that_fit(10.0, &[30.0, 30.0, 30.0], badge, 100.0), 3);
        // Two would fit alone, but then the badge would not.
        assert_eq!(chips_that_fit(10.0, &[30.0, 30.0, 30.0], badge, 80.0), 1);
        assert_eq!(chips_that_fit(10.0, &[30.0, 30.0, 30.0], badge, 85.0), 2);
        // Not even one: the badge alone.
        assert_eq!(chips_that_fit(10.0, &[300.0], badge, 80.0), 0);
    }

    #[::core::prelude::v1::test]
    fn empty_lists_are_empty() {
        let r = parse("", "  ");
        assert!(r.to.is_empty() && r.cc.is_empty());
    }
}
