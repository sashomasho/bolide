//! Centralized keyboard actions, context-scoped default bindings, and help metadata.
//!
//! Structured to mirror `notmuch-tauri`'s `[keys.global]`, `[keys.list]`, and
//! `[keys.thread]` sections so future TOML keymap overrides only need to plug
//! into this module without touching individual views.
//!
//! GPUI concepts illustrated here:
//! - Multi-key sequences (`"g g"`) handled natively by GPUI's key dispatcher
//! - Scoped `key_context` strings (`"ThreadList"`, `"ThreadView"`, `"QueryBar"`,
//!   `"BlitzMailView"`) so single-key navigation never interferes with text input
//! - Bubbling: child views (like `BlitzMailView`) handle `ctrl-c`, while navigation
//!   keys bubble up to `ThreadView` automatically

use crate::blitz_view::CopySelection;
use gpui_kit::*;

actions!(
    app,
    [
        Quit,
        ToggleHelp,
        ConfirmOverlay,
        DismissOverlay,
        UndoTag,
        ZoomIn,
        ZoomOut,
        ZoomReset,
        NewSearchTab,
        CloseTab,
        NextTab,
        PrevTab,
        SelectTab1,
        SelectTab2,
        SelectTab3,
        SelectTab4,
        SelectTab5,
        SelectTab6,
        SelectTab7,
        SelectTab8,
        SelectTab9,
    ]
);

actions!(
    list,
    [
        ListDown,
        ListUp,
        ListHalfPageDown,
        ListHalfPageUp,
        ListPageDown,
        ListPageUp,
        ListTop,
        ListBottom,
        ListNextUnread,
        ListPrevUnread,
        ListOpen,
        ListSearch,
        ListRefresh,
        ListArchive,
        ListToggleUnread,
        ListToggleFlag,
        ListEditTags,
        QueryEscape,
    ]
);

actions!(
    thread,
    [
        ThreadScrollDown,
        ThreadScrollUp,
        ThreadHalfPageDown,
        ThreadHalfPageUp,
        ThreadPageDown,
        ThreadPageUp,
        ThreadTop,
        ThreadBottom,
        ThreadNextMessage,
        ThreadPrevMessage,
        ThreadNextUnread,
        ThreadPrevUnread,
        ThreadToggleMessage,
        ThreadToggleAll,
        ThreadRemoteImages,
        ThreadToggleHtml,
        ThreadArchive,
        ThreadToggleUnread,
        ThreadToggleFlag,
        ThreadEditTags,
        ThreadNextThread,
        ThreadPrevThread,
        ThreadClose,
    ]
);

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
            HelpEntry { keys: "j / k / ↑ / ↓", description: "Move selection down / up" },
            HelpEntry { keys: "g g / G", description: "Jump to top / bottom (or Home / End)" },
            HelpEntry { keys: "Ctrl+d / Ctrl+u", description: "Half-page down / up" },
            HelpEntry { keys: "Ctrl+f / Ctrl+b", description: "Page down / up (or PgDn / PgUp)" },
            HelpEntry { keys: "Tab / Shift+Tab", description: "Next / previous unread thread (wraps)" },
            HelpEntry { keys: "Enter", description: "Open selected thread" },
            HelpEntry { keys: "/  or  Ctrl+l", description: "Focus query bar (Esc returns to list)" },
            HelpEntry { keys: "$  or  r", description: "Refresh current query" },
            HelpEntry { keys: "a", description: "Archive / unarchive thread (-/+inbox)" },
            HelpEntry { keys: "N", description: "Toggle unread on thread" },
            HelpEntry { keys: "*", description: "Toggle flagged on thread" },
            HelpEntry { keys: "l", description: "Edit tags on thread (+add -remove)" },
            HelpEntry { keys: "u", description: "Undo last tag change" },
        ],
    },
    HelpSection {
        title: "Thread View",
        entries: &[
            HelpEntry { keys: "j / k / ↑ / ↓", description: "Scroll thread down / up" },
            HelpEntry { keys: "Space / Shift+Space", description: "Page down / up (or PgDn / PgUp)" },
            HelpEntry { keys: "Ctrl+d / Ctrl+u", description: "Half-page down / up" },
            HelpEntry { keys: "g g / G", description: "Scroll to top / bottom" },
            HelpEntry { keys: "n / p", description: "Next / previous message" },
            HelpEntry { keys: "Tab / Shift+Tab", description: "Next / previous unread message" },
            HelpEntry { keys: "Enter / o", description: "Expand / collapse focused message" },
            HelpEntry { keys: "O", description: "Expand / collapse all messages" },
            HelpEntry { keys: "i", description: "Toggle remote images" },
            HelpEntry { keys: "H", description: "Toggle HTML (Blitz) / plain text (TextView)" },
            HelpEntry { keys: "a", description: "Archive / unarchive thread (-/+inbox)" },
            HelpEntry { keys: "N", description: "Toggle unread on focused message" },
            HelpEntry { keys: "*", description: "Toggle flagged on focused message" },
            HelpEntry { keys: "l", description: "Edit tags on focused message (+add -remove)" },
            HelpEntry { keys: "u", description: "Undo last tag change" },
            HelpEntry { keys: "J / K", description: "Open next / previous thread in list" },
            HelpEntry { keys: "q / Esc", description: "Close thread and return to list" },
        ],
    },
    HelpSection {
        title: "Tabs & Global",
        entries: &[
            HelpEntry { keys: "Ctrl+t", description: "Open new search tab" },
            HelpEntry { keys: "Ctrl+w  or  q", description: "Close current tab (keeps last tab open)" },
            HelpEntry { keys: "g t / g T  or  Ctrl+Tab", description: "Next / previous tab" },
            HelpEntry { keys: "Alt+1 .. Alt+9", description: "Switch directly to tab 1–9" },
            HelpEntry { keys: "Ctrl++ / Ctrl+- / Ctrl+0", description: "Zoom in / zoom out / reset (100%)" },
            HelpEntry { keys: "Ctrl+c", description: "Copy selected text in Blitz or TextView" },
            HelpEntry { keys: "?", description: "Toggle this keyboard shortcuts overlay" },
            HelpEntry { keys: "Ctrl+q", description: "Quit" },
        ],
    },
];

/// Register all default keybindings across GPUI key contexts.
pub fn bind_default_keys(cx: &mut App) {
    cx.bind_keys([
        // Global
        KeyBinding::new("ctrl-q", Quit, None),
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("ctrl-=", ZoomIn, None),
        KeyBinding::new("ctrl-+", ZoomIn, None),
        KeyBinding::new("ctrl-shift-=", ZoomIn, None),
        KeyBinding::new("cmd-=", ZoomIn, None),
        KeyBinding::new("cmd-+", ZoomIn, None),
        KeyBinding::new("ctrl--", ZoomOut, None),
        KeyBinding::new("ctrl-_", ZoomOut, None),
        KeyBinding::new("cmd--", ZoomOut, None),
        KeyBinding::new("ctrl-0", ZoomReset, None),
        KeyBinding::new("cmd-0", ZoomReset, None),
        // Tabs (global modifiers + Vim `g t` / `g T` in list/thread views)
        KeyBinding::new("ctrl-t", NewSearchTab, None),
        KeyBinding::new("cmd-t", NewSearchTab, None),
        KeyBinding::new("ctrl-w", CloseTab, None),
        KeyBinding::new("cmd-w", CloseTab, None),
        KeyBinding::new("ctrl-tab", NextTab, None),
        KeyBinding::new("ctrl-shift-tab", PrevTab, None),
        KeyBinding::new("alt-1", SelectTab1, None),
        KeyBinding::new("alt-2", SelectTab2, None),
        KeyBinding::new("alt-3", SelectTab3, None),
        KeyBinding::new("alt-4", SelectTab4, None),
        KeyBinding::new("alt-5", SelectTab5, None),
        KeyBinding::new("alt-6", SelectTab6, None),
        KeyBinding::new("alt-7", SelectTab7, None),
        KeyBinding::new("alt-8", SelectTab8, None),
        KeyBinding::new("alt-9", SelectTab9, None),
        KeyBinding::new("g t", NextTab, Some("ThreadList")),
        KeyBinding::new("g shift-t", PrevTab, Some("ThreadList")),
        KeyBinding::new("g t", NextTab, Some("ThreadView")),
        KeyBinding::new("g shift-t", PrevTab, Some("ThreadView")),
        KeyBinding::new("q", CloseTab, Some("ThreadList")),
        KeyBinding::new("?", ToggleHelp, Some("ThreadList")),
        KeyBinding::new("?", ToggleHelp, Some("ThreadView")),
        KeyBinding::new("u", UndoTag, Some("ThreadList")),
        KeyBinding::new("u", UndoTag, Some("ThreadView")),
        KeyBinding::new("escape", DismissOverlay, Some("HelpOverlay")),
        KeyBinding::new("q", DismissOverlay, Some("HelpOverlay")),
        KeyBinding::new("?", DismissOverlay, Some("HelpOverlay")),
        KeyBinding::new("escape", DismissOverlay, Some("TagPrompt")),
        KeyBinding::new("enter", ConfirmOverlay, Some("ConfirmUndo")),
        KeyBinding::new("y", ConfirmOverlay, Some("ConfirmUndo")),
        KeyBinding::new("escape", DismissOverlay, Some("ConfirmUndo")),
        KeyBinding::new("n", DismissOverlay, Some("ConfirmUndo")),
        KeyBinding::new("q", DismissOverlay, Some("ConfirmUndo")),
        // Selection copy inside Blitz HTML views
        KeyBinding::new("ctrl-c", CopySelection, Some("BlitzMailView")),
        KeyBinding::new("cmd-c", CopySelection, Some("BlitzMailView")),
        // Thread list (`[keys.list]`)
        KeyBinding::new("j", ListDown, Some("ThreadList")),
        KeyBinding::new("down", ListDown, Some("ThreadList")),
        KeyBinding::new("k", ListUp, Some("ThreadList")),
        KeyBinding::new("up", ListUp, Some("ThreadList")),
        KeyBinding::new("ctrl-d", ListHalfPageDown, Some("ThreadList")),
        KeyBinding::new("ctrl-u", ListHalfPageUp, Some("ThreadList")),
        KeyBinding::new("ctrl-f", ListPageDown, Some("ThreadList")),
        KeyBinding::new("pagedown", ListPageDown, Some("ThreadList")),
        KeyBinding::new("ctrl-b", ListPageUp, Some("ThreadList")),
        KeyBinding::new("pageup", ListPageUp, Some("ThreadList")),
        KeyBinding::new("g g", ListTop, Some("ThreadList")),
        KeyBinding::new("home", ListTop, Some("ThreadList")),
        KeyBinding::new("shift-g", ListBottom, Some("ThreadList")),
        KeyBinding::new("end", ListBottom, Some("ThreadList")),
        KeyBinding::new("tab", ListNextUnread, Some("ThreadList")),
        KeyBinding::new("shift-tab", ListPrevUnread, Some("ThreadList")),
        KeyBinding::new("enter", ListOpen, Some("ThreadList")),
        KeyBinding::new("/", ListSearch, Some("ThreadList")),
        KeyBinding::new("ctrl-l", ListSearch, Some("ThreadList")),
        KeyBinding::new("cmd-l", ListSearch, Some("ThreadList")),
        KeyBinding::new("$", ListRefresh, Some("ThreadList")),
        KeyBinding::new("r", ListRefresh, Some("ThreadList")),
        KeyBinding::new("a", ListArchive, Some("ThreadList")),
        KeyBinding::new("shift-n", ListToggleUnread, Some("ThreadList")),
        KeyBinding::new("*", ListToggleFlag, Some("ThreadList")),
        KeyBinding::new("l", ListEditTags, Some("ThreadList")),
        // Query bar
        KeyBinding::new("escape", QueryEscape, Some("QueryBar")),
        KeyBinding::new("ctrl-l", ListSearch, Some("QueryBar")),
        KeyBinding::new("cmd-l", ListSearch, Some("QueryBar")),
        // Thread view (`[keys.thread]`)
        KeyBinding::new("j", ThreadScrollDown, Some("ThreadView")),
        KeyBinding::new("down", ThreadScrollDown, Some("ThreadView")),
        KeyBinding::new("k", ThreadScrollUp, Some("ThreadView")),
        KeyBinding::new("up", ThreadScrollUp, Some("ThreadView")),
        KeyBinding::new("ctrl-d", ThreadHalfPageDown, Some("ThreadView")),
        KeyBinding::new("ctrl-u", ThreadHalfPageUp, Some("ThreadView")),
        KeyBinding::new("space", ThreadPageDown, Some("ThreadView")),
        KeyBinding::new("pagedown", ThreadPageDown, Some("ThreadView")),
        KeyBinding::new("shift-space", ThreadPageUp, Some("ThreadView")),
        KeyBinding::new("pageup", ThreadPageUp, Some("ThreadView")),
        KeyBinding::new("g g", ThreadTop, Some("ThreadView")),
        KeyBinding::new("home", ThreadTop, Some("ThreadView")),
        KeyBinding::new("shift-g", ThreadBottom, Some("ThreadView")),
        KeyBinding::new("end", ThreadBottom, Some("ThreadView")),
        KeyBinding::new("n", ThreadNextMessage, Some("ThreadView")),
        KeyBinding::new("p", ThreadPrevMessage, Some("ThreadView")),
        KeyBinding::new("tab", ThreadNextUnread, Some("ThreadView")),
        KeyBinding::new("shift-tab", ThreadPrevUnread, Some("ThreadView")),
        KeyBinding::new("enter", ThreadToggleMessage, Some("ThreadView")),
        KeyBinding::new("o", ThreadToggleMessage, Some("ThreadView")),
        KeyBinding::new("shift-o", ThreadToggleAll, Some("ThreadView")),
        KeyBinding::new("i", ThreadRemoteImages, Some("ThreadView")),
        KeyBinding::new("shift-h", ThreadToggleHtml, Some("ThreadView")),
        KeyBinding::new("a", ThreadArchive, Some("ThreadView")),
        KeyBinding::new("shift-n", ThreadToggleUnread, Some("ThreadView")),
        KeyBinding::new("*", ThreadToggleFlag, Some("ThreadView")),
        KeyBinding::new("l", ThreadEditTags, Some("ThreadView")),
        KeyBinding::new("shift-j", ThreadNextThread, Some("ThreadView")),
        KeyBinding::new("shift-k", ThreadPrevThread, Some("ThreadView")),
        KeyBinding::new("q", ThreadClose, Some("ThreadView")),
        KeyBinding::new("escape", ThreadClose, Some("ThreadView")),
    ]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn zoom_keystrokes_parse() {
        for spec in [
            "ctrl-=",
            "ctrl-+",
            "ctrl-shift-=",
            "ctrl--",
            "ctrl-_",
            "ctrl-0",
            "cmd-=",
            "cmd--",
            "cmd-0",
            "a",
            "shift-n",
            "*",
            "l",
            "u",
            "ctrl-t",
            "ctrl-w",
            "ctrl-tab",
            "ctrl-shift-tab",
            "alt-1",
            "alt-9",
            "shift-t",
        ] {
            assert!(
                Keystroke::parse(spec).is_ok(),
                "failed to parse keystroke `{spec}`"
            );
        }
    }
}
