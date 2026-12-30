//! The help overlay's sections, and its filter.

/// Whether a help row matches the filter: every word of it appears in the
/// row's keys, description or section title (any case), as in notmuch-tauri.
pub fn help_entry_matches(filter: &str, section: &str, keys: &str, description: &str) -> bool {
    let hay = format!("{keys} {description} {section}").to_lowercase();
    filter
        .to_lowercase()
        .split_whitespace()
        .all(|w| hay.contains(w))
}

pub struct HelpEntry {
    pub keys: &'static str,
    pub description: &'static str,
}

pub struct HelpSection {
    pub title: &'static str,
    pub entries: &'static [HelpEntry],
}

pub const HELP_SECTIONS: &[HelpSection] = &[
    HelpSection {
        title: "Thread List",
        entries: &[
            HelpEntry {
                keys: "j / k / ↑ / ↓",
                description: "Move selection down / up",
            },
            HelpEntry {
                keys: "g g / G",
                description: "Jump to top / bottom (or Home / End)",
            },
            HelpEntry {
                keys: "Ctrl+d / Ctrl+u",
                description: "Half-page down / up",
            },
            HelpEntry {
                keys: "Ctrl+f / Ctrl+b",
                description: "Page down / up (or PgDn / PgUp)",
            },
            HelpEntry {
                keys: "Tab / Shift+Tab",
                description: "Next / previous unread thread (wraps)",
            },
            HelpEntry {
                keys: "Enter",
                description: "Open selected thread (with the preview pane: move into the preview)",
            },
            HelpEntry {
                keys: "Shift+Enter",
                description: "Open selected thread in its own tab",
            },
            HelpEntry {
                keys: "Ctrl+\\",
                description: "Toggle the preview pane beside the list",
            },
            HelpEntry {
                keys: "/  or  Ctrl+l",
                description: "Focus query bar (tag:, is:, from:, to: complete: ↑/↓ or Ctrl+n/p walk, Tab accepts, Esc returns)",
            },
            HelpEntry {
                keys: "↑ / ↓  in query bar",
                description: "Past queries starting with what you typed (when no suggestions show)",
            },
            HelpEntry {
                keys: "$  or  r",
                description: "Refresh current query",
            },
            HelpEntry {
                keys: "a",
                description: "Archive / unarchive thread (-/+inbox)",
            },
            HelpEntry {
                keys: "S",
                description: "Mark spam / not spam (+spam -inbox)",
            },
            HelpEntry {
                keys: "D",
                description: "Mark deleted / undelete (+deleted -inbox)",
            },
            HelpEntry {
                keys: "N",
                description: "Toggle unread on thread",
            },
            HelpEntry {
                keys: "*",
                description: "Toggle flagged on thread",
            },
            HelpEntry {
                keys: "l",
                description: "Edit tags (+add -remove · ↑/↓ or Ctrl+n/p walk, Tab accepts, Esc returns)",
            },
            HelpEntry {
                keys: "F",
                description: "More from this sender (new search tab)",
            },
            HelpEntry {
                keys: "t / T / v",
                description: "Mark thread / mark all / visual range (Esc clears)",
            },
            HelpEntry {
                keys: "u",
                description: "Undo last tag change",
            },
        ],
    },
    HelpSection {
        title: "Thread View",
        entries: &[
            HelpEntry {
                keys: "j / k / ↑ / ↓",
                description: "Scroll thread down / up",
            },
            HelpEntry {
                keys: "Space / Shift+Space",
                description: "Page down / up (or PgDn / PgUp)",
            },
            HelpEntry {
                keys: "Ctrl+d / Ctrl+u",
                description: "Half-page down / up",
            },
            HelpEntry {
                keys: "g g / G",
                description: "Scroll to top / bottom",
            },
            HelpEntry {
                keys: "n / p",
                description: "Next / previous message",
            },
            HelpEntry {
                keys: "Tab / Shift+Tab",
                description: "Next / previous unread message",
            },
            HelpEntry {
                keys: "Enter / o",
                description: "Expand / collapse focused message",
            },
            HelpEntry {
                keys: "O",
                description: "Expand / collapse all messages",
            },
            HelpEntry {
                keys: "i",
                description: "Toggle remote images",
            },
            HelpEntry {
                keys: "d",
                description: "Decrypt the message (GnuPG may ask for the passphrase)",
            },
            HelpEntry {
                keys: "H",
                description: "Toggle HTML / plain text",
            },
            HelpEntry {
                keys: "z",
                description: "Show / hide long quotes and earlier messages in plain text",
            },
            HelpEntry {
                keys: "I",
                description: "Show / hide small images (logos, icons) under plain text",
            },
            HelpEntry {
                keys: ".",
                description: "Show / hide all header fields of focused message",
            },
            HelpEntry {
                keys: ",",
                description: "Expand / collapse full recipients (To / Cc) of focused message",
            },
            HelpEntry {
                keys: "a",
                description: "Archive / unarchive thread (-/+inbox)",
            },
            HelpEntry {
                keys: "S",
                description: "Mark thread spam / not spam (+spam -inbox)",
            },
            HelpEntry {
                keys: "D",
                description: "Mark thread deleted / undelete (+deleted -inbox)",
            },
            HelpEntry {
                keys: "N",
                description: "Toggle unread on focused message",
            },
            HelpEntry {
                keys: "*",
                description: "Toggle flagged on focused message",
            },
            HelpEntry {
                keys: "l",
                description: "Edit tags on focused message (+add -remove)",
            },
            HelpEntry {
                keys: "F",
                description: "More from focused sender (new search tab)",
            },
            HelpEntry {
                keys: "/  or  Ctrl+f",
                description: "Find in thread (n/p step matches, Esc clears)",
            },
            HelpEntry {
                keys: "A",
                description: "Attachments bar (j/k/1-9 choose, v preview, Enter open, s save, a save as, S save all)",
            },
            HelpEntry {
                keys: "click a thumbnail",
                description: "Image preview (←/→ or h/l step, +/- or wheel zoom, 0 fit, 1 actual size, drag to pan, double-click fit/actual, Enter open, s save, Esc close)",
            },
            HelpEntry {
                keys: "r / R",
                description: "Reply to sender / reply to all",
            },
            HelpEntry {
                keys: "f / Alt+f",
                description: "Forward inline / forward as .eml attachment",
            },
            HelpEntry {
                keys: "e",
                description: "Edit focused message (when tagged draft)",
            },
            HelpEntry {
                keys: "t / T / v",
                description: "Mark message / mark all / visual range (Esc clears)",
            },
            HelpEntry {
                keys: "u",
                description: "Undo last tag change",
            },
            HelpEntry {
                keys: "J / K",
                description: "Open next / previous thread in list",
            },
            HelpEntry {
                keys: "q / Esc",
                description: "Close thread and return to list (preview pane: back to the list)",
            },
        ],
    },
    HelpSection {
        title: "Saved Searches Sidebar",
        entries: &[
            HelpEntry {
                keys: "s",
                description: "Focus saved-searches sidebar",
            },
            HelpEntry {
                keys: "B",
                description: "Toggle full sidebar / narrow icon rail",
            },
            HelpEntry {
                keys: "P",
                description: "Show / hide performance stats in the status bar",
            },
            HelpEntry {
                keys: "W",
                description: "Save current search query to sidebar",
            },
            HelpEntry {
                keys: "j / k / ↑ / ↓",
                description: "Move cursor in sidebar",
            },
            HelpEntry {
                keys: "Enter / Space",
                description: "Open search or toggle group",
            },
            HelpEntry {
                keys: "o",
                description: "Open search in a new tab",
            },
            HelpEntry {
                keys: "a / e / D",
                description: "Add / edit / delete saved search",
            },
            HelpEntry {
                keys: "J / K",
                description: "Move search or group down / up",
            },
            HelpEntry {
                keys: "Right-click",
                description: "Open search context menu",
            },
            HelpEntry {
                keys: "Esc / q",
                description: "Return focus from sidebar",
            },
        ],
    },
    HelpSection {
        title: "Compose",
        entries: &[
            HelpEntry {
                keys: "m",
                description: "Compose a new message (new tab)",
            },
            HelpEntry {
                keys: "Ctrl+Enter",
                description: "Send message (asks confirmation first)",
            },
            HelpEntry {
                keys: "Ctrl+s",
                description: "Save draft to Drafts folder",
            },
            HelpEntry {
                keys: "Tab / Shift+Tab",
                description: "Complete address or move between header fields",
            },
            HelpEntry {
                keys: "Esc",
                description: "Leave text field for single-key compose commands",
            },
            HelpEntry {
                keys: "i / Enter",
                description: "Return focus to message body (outside fields)",
            },
            HelpEntry {
                keys: "a",
                description: "Attach files (outside fields)",
            },
            HelpEntry {
                keys: "S",
                description: "Toggle signature on / off (outside fields)",
            },
            HelpEntry {
                keys: "E",
                description: "Edit body in external $EDITOR (outside fields)",
            },
            HelpEntry {
                keys: "q",
                description: "Close compose tab (asks if unsaved, outside fields)",
            },
        ],
    },
    HelpSection {
        title: "Tabs & Global",
        entries: &[
            HelpEntry {
                keys: "Ctrl+t",
                description: "Open new search tab",
            },
            HelpEntry {
                keys: "Ctrl+w  or  q",
                description: "Close current tab (keeps last tab open)",
            },
            HelpEntry {
                keys: "g t / g T  or  Ctrl+Tab",
                description: "Next / previous tab",
            },
            HelpEntry {
                keys: "Alt+1 .. Alt+9",
                description: "Switch directly to tab 1–9",
            },
            HelpEntry {
                keys: "Ctrl++ / Ctrl+- / Ctrl+0",
                description: "Zoom in / zoom out / reset (100%)",
            },
            HelpEntry {
                keys: "Ctrl+c",
                description: "Copy selected text",
            },
            HelpEntry {
                keys: "?",
                description: "Toggle this keyboard shortcuts overlay",
            },
            HelpEntry {
                keys: "Ctrl+q",
                description: "Quit",
            },
        ],
    },
];
