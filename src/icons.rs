//! Lucide SVG icon catalog backed by `gpui_kit::assets::AllAssets` (1,830 icons),
//! with friendly Material Symbols name aliases so configs copied from
//! `notmuch-tauri` continue to render matching icons automatically.

use gpui_kit::assets::AllAssets;
use gpui_kit::component::Icon;
use gpui_kit::*;
use std::collections::HashSet;
use std::sync::LazyLock;

/// All bundled Lucide icon names (e.g. `"inbox"`, `"trash-2"`, `"bug"`), sorted.
static ALL_ICONS: LazyLock<Vec<String>> = LazyLock::new(|| {
    let mut names: Vec<String> = AllAssets
        .list("icons/")
        .unwrap_or_default()
        .into_iter()
        .filter_map(|p| {
            let s = p.as_ref();
            let rest = s.strip_prefix("icons/")?;
            let stem = rest.strip_suffix(".svg")?;
            if stem.is_empty() || stem.contains('/') {
                None
            } else {
                Some(stem.to_string())
            }
        })
        .collect();
    names.sort_unstable();
    names.dedup();
    names
});

static ICON_SET: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| ALL_ICONS.iter().map(String::as_str).collect());

/// Curated mail-friendly Lucide icons shown before the user types a filter.
pub const SUGGESTED_ICONS: &[&str] = &[
    "inbox",
    "mail",
    "mail-open",
    "mails",
    "send",
    "archive",
    "star",
    "flag",
    "bookmark",
    "tag",
    "tags",
    "pin",
    "bell",
    "clock",
    "calendar",
    "folder",
    "folder-open",
    "file-text",
    "file-pen",
    "paperclip",
    "trash",
    "shield-alert",
    "triangle-alert",
    "octagon-alert",
    "ban",
    "briefcase",
    "building-2",
    "house",
    "user",
    "users",
    "message-square",
    "messages-square",
    "at-sign",
    "code",
    "terminal",
    "bug",
    "wrench",
    "git-branch",
    "git-pull-request",
    "server",
    "database",
    "cloud",
    "globe",
    "lock",
    "shield",
    "badge-check",
    "circle-check",
    "check-check",
    "list-todo",
    "shopping-cart",
    "receipt-text",
    "credit-card",
    "landmark",
    "wallet",
    "truck",
    "plane",
    "car",
    "utensils",
    "heart",
    "sparkles",
    "flame",
    "rocket",
    "newspaper",
    "rss",
    "graduation-cap",
    "music",
    "gamepad-2",
    "paw-print",
    "lightbulb",
    "eye",
    "search",
    "list-filter",
];

/// Map common Material Symbols names (from `notmuch-tauri` configs) to the
/// closest Lucide icon name in `AllAssets`.
fn material_alias(name: &str) -> Option<&'static str> {
    Some(match name {
        "all_inbox" | "move_to_inbox" => "inbox",
        "mark_email_unread" | "markunread_mailbox" => "mail",
        "mark_email_read" | "drafts" => "mail-open",
        "outbox" | "forward_to_inbox" => "send",
        "alternate_email" => "at-sign",
        "contact_mail" => "contact",
        "unarchive" => "archive-restore",
        "label" | "label_important" => "tag",
        "priority_high" | "warning" => "triangle-alert",
        "push_pin" => "pin",
        "report" => "octagon-alert",
        "block" => "ban",
        "trash-2" | "delete" | "delete_forever" => "trash",
        "schedule" | "hourglass_empty" | "pending" => "clock",
        "today" | "event" | "calendar_month" => "calendar",
        "notifications" | "notifications_active" => "bell",
        "campaign" => "megaphone",
        "rss_feed" => "rss",
        "forum" => "messages-square",
        "chat" => "message-circle",
        "work" => "briefcase",
        "home" => "house",
        "person" => "user",
        "group" | "family_restroom" => "users",
        "favorite" => "heart",
        "support_agent" => "headset",
        "school" => "graduation-cap",
        "bug_report" => "bug",
        "build" => "wrench",
        "shopping_cart" => "shopping-cart",
        "receipt_long" => "receipt-text",
        "payments" => "credit-card",
        "account_balance" => "landmark",
        "savings" => "piggy-bank",
        "sell" => "tags",
        "local_shipping" => "truck",
        "flight" => "plane",
        "travel_explore" | "public" => "globe",
        "directions_car" => "car",
        "apartment" => "building-2",
        "restaurant" => "utensils",
        "local_hospital" | "health_and_safety" => "heart-pulse",
        "pets" => "paw-print",
        "music_note" => "music",
        "sports_esports" => "gamepad-2",
        "sports_soccer" => "trophy",
        "security" => "shield",
        "verified" => "badge-check",
        "verified_user" => "shield-check",
        "check_box" => "square-check",
        "reply_all" => "reply-all",
        "new_releases" => "badge-alert",
        "task_alt" | "check_circle" => "circle-check",
        "done_all" => "check-check",
        "visibility" => "eye",
        "attach_file" => "paperclip",
        "description" => "file-text",
        "auto_awesome" => "sparkles",
        "error" => "circle-alert",
        "info" => "info",
        "settings" => "settings",
        _ => return None,
    })
}

/// Resolve a user-supplied icon name (Lucide or Material Symbols alias) to a
/// canonical Lucide name present in `AllAssets`.
pub fn resolve_icon_name(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(&exact) = ICON_SET.get(lower.as_str()) {
        return Some(exact);
    }
    let hyphenated = lower.replace('_', "-");
    if let Some(&exact) = ICON_SET.get(hyphenated.as_str()) {
        return Some(exact);
    }
    if let Some(alias) = material_alias(lower.as_str())
        && let Some(&exact) = ICON_SET.get(alias)
    {
        return Some(exact);
    }
    None
}

/// Asset path (`"icons/<name>.svg"`) for a canonical Lucide icon name.
pub fn icon_asset_path(lucide_name: &str) -> SharedString {
    format!("icons/{lucide_name}.svg").into()
}

/// Choose a sensible default Lucide icon for a search when no explicit `icon`
/// was configured.
pub fn default_icon_for_search(name: &str, query: &str) -> &'static str {
    let q = query.trim().to_ascii_lowercase().replace("is:", "tag:");
    let n = name.trim().to_ascii_lowercase();
    if q == "tag:inbox" || n == "inbox" {
        "inbox"
    } else if q == "tag:unread" || n == "unread" {
        "mail"
    } else if q == "tag:flagged" || n == "flagged" || n == "starred" {
        "star"
    } else if q == "tag:sent" || n == "sent" {
        "send"
    } else if q == "tag:draft" || q == "tag:drafts" || n == "drafts" {
        "file-pen"
    } else if q == "tag:deleted" || q == "tag:trash" || n == "trash" || n == "deleted" {
        "trash"
    } else if q == "tag:spam" || n == "spam" {
        "octagon-alert"
    } else if q == "*" || n == "all" || n == "all mail" {
        "mails"
    } else if q.contains("tag:attachment") {
        "paperclip"
    } else if q.contains("date:") {
        "calendar"
    } else {
        "search"
    }
}

/// Resolve the effective Lucide icon for a saved search (explicit icon first,
/// otherwise smart query-based default).
pub fn effective_search_icon(icon: Option<&str>, name: &str, query: &str) -> &'static str {
    icon.and_then(resolve_icon_name)
        .unwrap_or_else(|| default_icon_for_search(name, query))
}

/// Build a GPUI `Icon` element for any Lucide name in `AllAssets`.
pub fn lucide_icon(lucide_name: &str) -> Icon {
    Icon::empty().path(icon_asset_path(lucide_name))
}

/// Search the full 1,830-icon Lucide catalog (showing `SUGGESTED_ICONS` when
/// `query` is empty). Ranks exact match → prefix → word prefix → substring.
pub fn search_icons(query: &str, limit: usize) -> Vec<&'static str> {
    let q = query.trim().to_ascii_lowercase().replace('_', "-");
    if q.is_empty() {
        return SUGGESTED_ICONS
            .iter()
            .copied()
            .filter(|n| ICON_SET.contains(n))
            .take(limit)
            .collect();
    }

    let tokens: Vec<&str> = q
        .split(|c: char| c.is_whitespace() || c == '-')
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return Vec::new();
    }

    // If the user typed a Material Symbols name (e.g. "bug_report"), prioritize its alias.
    let alias_hit = material_alias(&query.trim().to_ascii_lowercase().replace('-', "_"));

    let mut ranked: Vec<(u8, usize, &'static str)> = ALL_ICONS
        .iter()
        .filter_map(|name| {
            let s = name.as_str();
            if Some(s) == alias_hit {
                return Some((0, s.len(), s));
            }
            if !tokens.iter().all(|t| s.contains(t)) {
                return None;
            }
            let rank = if s == q {
                0
            } else if s.starts_with(&q) {
                1
            } else if s.split('-').any(|w| w.starts_with(tokens[0])) {
                2
            } else {
                3
            };
            Some((rank, s.len(), s))
        })
        .collect();

    ranked.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(b.2)));
    ranked.into_iter().take(limit).map(|(_, _, s)| s).collect()
}

/// Built-in default `[tag-icons]` mapping (matching `notmuch-tauri`'s status
/// tags, using canonical Lucide icon names).
pub const DEFAULT_TAG_ICONS: &[(&str, &str)] = &[
    ("inbox", "inbox"),
    ("replied", "reply"),
    ("passed", "forward"),
    ("attachment", "paperclip"),
    ("encrypted", "lock"),
    ("signed", "shield-check"),
    ("flagged", "star"),
];

/// Default Lucide icon name for a status tag when not overridden in `[tag-icons]`.
pub fn default_tag_icon(tag: &str) -> Option<&'static str> {
    DEFAULT_TAG_ICONS
        .iter()
        .find_map(|&(t, icon)| (t == tag).then_some(icon))
}

/// Human-friendly tooltip label for a status icon tag (matching `notmuch-tauri`).
pub fn tag_icon_tooltip(tag: &str) -> &str {
    match tag {
        "inbox" => "in inbox",
        "passed" => "forwarded",
        "attachment" => "has attachments",
        other => other,
    }
}

/// Total number of Lucide icons available in `AllAssets`.
pub fn total_icon_count() -> usize {
    ALL_ICONS.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn icons_used_by_menus_and_cards_exist() {
        for name in [
            "funnel",
            "external-link",
            "copy",
            "lock",
            "lock-open",
            "triangle-alert",
            "shield",
            "shield-check",
            "shield-alert",
            "shield-x",
            "app-window",
            "panel-right",
            "ellipsis",
        ] {
            assert!(ALL_ICONS.iter().any(|n| n == name), "missing icon {name}");
        }
    }

    #[::core::prelude::v1::test]
    fn loads_full_lucide_catalog_and_resolves_aliases() {
        assert!(
            total_icon_count() > 1000,
            "expected >1000 icons in AllAssets, got {}",
            total_icon_count()
        );
        assert_eq!(resolve_icon_name("inbox"), Some("inbox"));
        assert_eq!(resolve_icon_name("trash"), Some("trash"));
        assert_eq!(resolve_icon_name("trash-2"), Some("trash"));
        assert_eq!(resolve_icon_name("bug_report"), Some("bug"));
        assert_eq!(resolve_icon_name("work"), Some("briefcase"));
        assert_eq!(resolve_icon_name("notifications"), Some("bell"));
        assert_eq!(resolve_icon_name("not-a-real-icon-xyz"), None);
    }

    #[::core::prelude::v1::test]
    fn suggested_icons_all_exist_and_search_ranks_exact_first() {
        for &name in SUGGESTED_ICONS {
            assert!(
                resolve_icon_name(name).is_some(),
                "suggested icon `{name}` missing from AllAssets"
            );
        }
        let hits = search_icons("mail", 10);
        assert_eq!(hits.first().copied(), Some("mail"));
        let alias_hits = search_icons("bug_report", 5);
        assert_eq!(alias_hits.first().copied(), Some("bug"));

        for &(tag, icon) in DEFAULT_TAG_ICONS {
            assert_eq!(
                resolve_icon_name(icon),
                Some(icon),
                "default tag icon `{icon}` for `{tag}` missing from AllAssets"
            );
        }
        assert_eq!(resolve_icon_name("attach_file"), Some("paperclip"));
        assert_eq!(resolve_icon_name("verified_user"), Some("shield-check"));
        assert_eq!(resolve_icon_name("check_box"), Some("square-check"));
        assert_eq!(resolve_icon_name("label"), Some("tag"));
        for toolbar_icon in [
            "search",
            "archive",
            "inbox",
            "octagon-alert",
            "trash",
            "mail",
            "mail-open",
            "star",
            "tag",
            "refresh-cw",
            "undo-2",
            "bookmark-plus",
            "chevron-up",
            "chevron-down",
            "chevrons-up-down",
            "chevrons-down-up",
            "arrow-left",
            "image",
            "check",
            "palette",
            "x",
            "paperclip",
            "download",
            "external-link",
            "save",
            "triangle-alert",
            "film",
            "music",
            "file-archive",
            "file-spreadsheet",
            "presentation",
            "file-code",
            "contact",
            "file",
            "send",
            "signature",
            "terminal",
            "reply",
            "reply-all",
            "forward",
            "file-pen-line",
            "square-pen",
            "pen-line",
        ] {
            assert_eq!(
                resolve_icon_name(toolbar_icon),
                Some(toolbar_icon),
                "toolbar icon `{toolbar_icon}` missing from AllAssets"
            );
        }
    }
}
