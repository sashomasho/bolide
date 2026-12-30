//! The configurable actions: each one's `[keys.<scope>]` name, key contexts
//! and default keys.

use super::*;

pub(super) struct BindSpec {
    pub(super) scope: &'static str,
    pub(super) name: &'static str,
    pub(super) contexts: &'static [Option<&'static str>],
    pub(super) defaults: &'static [&'static str],
    pub(super) action: fn() -> Box<dyn Action>,
}

pub(super) fn configurable_specs() -> Vec<BindSpec> {
    const GLOBAL: &[Option<&str>] = &[None];
    const LIST: &[Option<&str>] = &[Some("ThreadList")];
    const THREAD: &[Option<&str>] = &[Some("ThreadView")];
    const SIDEBAR: &[Option<&str>] = &[Some("Sidebar")];
    const COMPOSE_NORMAL: &[Option<&str>] = &[Some("ComposeNormal")];
    const COMPOSE_ANY: &[Option<&str>] = &[Some("ComposeView"), Some("ComposeView > Input")];
    const LIST_AND_THREAD: &[Option<&str>] = &[Some("ThreadList"), Some("ThreadView")];
    const ALL_PANES: &[Option<&str>] = &[
        Some("ThreadList"),
        Some("ThreadView"),
        Some("Sidebar"),
        Some("ComposeNormal"),
    ];

    macro_rules! spec {
        ($scope:expr, $name:expr, $contexts:expr, $defaults:expr, $action:ident) => {
            BindSpec {
                scope: $scope,
                name: $name,
                contexts: $contexts,
                defaults: $defaults,
                action: || Box::new($action),
            }
        };
    }

    vec![
        // Global (`[keys.global]`)
        spec!("global", "quit", GLOBAL, &["ctrl-q", "cmd-q"], Quit),
        spec!(
            "global",
            "zoom-in",
            GLOBAL,
            &["ctrl-=", "ctrl-+", "ctrl-shift-=", "cmd-=", "cmd-+"],
            ZoomIn
        ),
        spec!(
            "global",
            "zoom-out",
            GLOBAL,
            &["ctrl--", "ctrl-_", "cmd--"],
            ZoomOut
        ),
        spec!(
            "global",
            "zoom-reset",
            GLOBAL,
            &["ctrl-0", "cmd-0"],
            ZoomReset
        ),
        spec!(
            "global",
            "new-search",
            GLOBAL,
            &["ctrl-t", "cmd-t"],
            NewSearchTab
        ),
        spec!(
            "global",
            "close-tab",
            GLOBAL,
            &["ctrl-w", "cmd-w"],
            CloseTab
        ),
        spec!("global", "next-tab", GLOBAL, &["ctrl-tab"], NextTab),
        spec!("global", "prev-tab", GLOBAL, &["ctrl-shift-tab"], PrevTab),
        spec!("global", "tab-1", GLOBAL, &["alt-1"], SelectTab1),
        spec!("global", "tab-2", GLOBAL, &["alt-2"], SelectTab2),
        spec!("global", "tab-3", GLOBAL, &["alt-3"], SelectTab3),
        spec!("global", "tab-4", GLOBAL, &["alt-4"], SelectTab4),
        spec!("global", "tab-5", GLOBAL, &["alt-5"], SelectTab5),
        spec!("global", "tab-6", GLOBAL, &["alt-6"], SelectTab6),
        spec!("global", "tab-7", GLOBAL, &["alt-7"], SelectTab7),
        spec!("global", "tab-8", GLOBAL, &["alt-8"], SelectTab8),
        spec!("global", "tab-9", GLOBAL, &["alt-9"], SelectTab9),
        spec!("global", "help", ALL_PANES, &["?"], ToggleHelp),
        spec!("global", "undo", LIST_AND_THREAD, &["u"], UndoTag),
        spec!(
            "global",
            "focus-sidebar",
            LIST_AND_THREAD,
            &["s"],
            FocusSidebar
        ),
        spec!(
            "global",
            "toggle-sidebar",
            ALL_PANES,
            &["shift-b"],
            ToggleSidebar
        ),
        spec!(
            "global",
            "toggle-preview",
            ALL_PANES,
            &["ctrl-\\"],
            TogglePreview
        ),
        spec!("global", "toggle-perf", ALL_PANES, &["shift-p"], TogglePerf),
        spec!(
            "global",
            "save-search",
            LIST,
            &["shift-w"],
            SaveCurrentSearch
        ),
        spec!("global", "compose", ALL_PANES, &["m"], ComposeNew),
        // Sidebar (`[keys.sidebar]`)
        spec!("sidebar", "down", SIDEBAR, &["j", "down"], SidebarDown),
        spec!("sidebar", "up", SIDEBAR, &["k", "up"], SidebarUp),
        spec!("sidebar", "open", SIDEBAR, &["enter", "space"], SidebarOpen),
        spec!(
            "sidebar",
            "open-new-tab",
            SIDEBAR,
            &["o"],
            SidebarOpenNewTab
        ),
        spec!("sidebar", "new", SIDEBAR, &["a", "n"], SidebarNew),
        spec!("sidebar", "edit", SIDEBAR, &["e", "shift-e"], SidebarEdit),
        spec!("sidebar", "delete", SIDEBAR, &["shift-d"], SidebarDelete),
        spec!("sidebar", "move-up", SIDEBAR, &["shift-k"], SidebarMoveUp),
        spec!(
            "sidebar",
            "move-down",
            SIDEBAR,
            &["shift-j"],
            SidebarMoveDown
        ),
        spec!(
            "sidebar",
            "escape",
            SIDEBAR,
            &["escape", "q"],
            SidebarEscape
        ),
        // Thread list (`[keys.list]`)
        spec!("list", "down", LIST, &["j", "down"], ListDown),
        spec!("list", "up", LIST, &["k", "up"], ListUp),
        spec!(
            "list",
            "half-page-down",
            LIST,
            &["ctrl-d"],
            ListHalfPageDown
        ),
        spec!("list", "half-page-up", LIST, &["ctrl-u"], ListHalfPageUp),
        spec!(
            "list",
            "page-down",
            LIST,
            &["ctrl-f", "pagedown"],
            ListPageDown
        ),
        spec!("list", "page-up", LIST, &["ctrl-b", "pageup"], ListPageUp),
        spec!("list", "top", LIST, &["g g", "home"], ListTop),
        spec!("list", "bottom", LIST, &["shift-g", "end"], ListBottom),
        spec!("list", "next-unread", LIST, &["tab"], ListNextUnread),
        spec!("list", "prev-unread", LIST, &["shift-tab"], ListPrevUnread),
        spec!("list", "open", LIST, &["enter"], ListOpen),
        spec!("list", "open-tab", LIST, &["shift-enter"], ListOpenTab),
        spec!(
            "list",
            "search",
            LIST,
            &["/", "ctrl-l", "cmd-l"],
            ListSearch
        ),
        spec!("list", "refresh", LIST, &["$", "r"], ListRefresh),
        spec!("list", "archive", LIST, &["a"], ListArchive),
        spec!("list", "spam", LIST, &["shift-s"], ListSpam),
        spec!("list", "delete", LIST, &["shift-d"], ListDelete),
        spec!("list", "unread", LIST, &["shift-n"], ListToggleUnread),
        spec!("list", "flag", LIST, &["*"], ListToggleFlag),
        spec!("list", "tags", LIST, &["l"], ListEditTags),
        spec!("list", "sender", LIST, &["shift-f"], ListSender),
        spec!("list", "toggle-mark", LIST, &["t"], ListToggleMark),
        spec!("list", "mark-all", LIST, &["shift-t"], ListMarkAll),
        spec!("list", "visual", LIST, &["v"], ListVisual),
        spec!("list", "clear-marks", LIST, &["escape"], ListClearMarks),
        spec!("list", "close-tab", LIST, &["q"], CloseTab),
        // Thread view (`[keys.thread]`)
        spec!(
            "thread",
            "scroll-down",
            THREAD,
            &["j", "down"],
            ThreadScrollDown
        ),
        spec!("thread", "scroll-up", THREAD, &["k", "up"], ThreadScrollUp),
        spec!(
            "thread",
            "half-page-down",
            THREAD,
            &["ctrl-d"],
            ThreadHalfPageDown
        ),
        spec!(
            "thread",
            "half-page-up",
            THREAD,
            &["ctrl-u"],
            ThreadHalfPageUp
        ),
        spec!(
            "thread",
            "page-down",
            THREAD,
            &["space", "pagedown"],
            ThreadPageDown
        ),
        spec!(
            "thread",
            "page-up",
            THREAD,
            &["shift-space", "pageup"],
            ThreadPageUp
        ),
        spec!("thread", "top", THREAD, &["g g", "home"], ThreadTop),
        spec!(
            "thread",
            "bottom",
            THREAD,
            &["shift-g", "end"],
            ThreadBottom
        ),
        spec!("thread", "next-message", THREAD, &["n"], ThreadNextMessage),
        spec!("thread", "prev-message", THREAD, &["p"], ThreadPrevMessage),
        spec!("thread", "next-unread", THREAD, &["tab"], ThreadNextUnread),
        spec!(
            "thread",
            "prev-unread",
            THREAD,
            &["shift-tab"],
            ThreadPrevUnread
        ),
        spec!(
            "thread",
            "toggle-message",
            THREAD,
            &["enter", "o"],
            ThreadToggleMessage
        ),
        spec!(
            "thread",
            "toggle-all",
            THREAD,
            &["shift-o"],
            ThreadToggleAll
        ),
        spec!(
            "thread",
            "remote-images",
            THREAD,
            &["i"],
            ThreadRemoteImages
        ),
        spec!("thread", "decrypt", THREAD, &["d"], ThreadDecrypt),
        spec!(
            "thread",
            "toggle-html",
            THREAD,
            &["shift-h"],
            ThreadToggleHtml
        ),
        spec!(
            "thread",
            "toggle-quotes",
            THREAD,
            &["z"],
            ThreadToggleQuotes
        ),
        spec!(
            "thread",
            "toggle-small-images",
            THREAD,
            &["shift-i"],
            ThreadToggleSmallImages
        ),
        spec!(
            "thread",
            "toggle-headers",
            THREAD,
            &["."],
            ThreadToggleHeaders
        ),
        spec!(
            "thread",
            "toggle-recipients",
            THREAD,
            &[","],
            ThreadToggleRecipients
        ),
        spec!("thread", "archive", THREAD, &["a"], ThreadArchive),
        spec!("thread", "spam", THREAD, &["shift-s"], ThreadSpam),
        spec!("thread", "delete", THREAD, &["shift-d"], ThreadDelete),
        spec!("thread", "unread", THREAD, &["shift-n"], ThreadToggleUnread),
        spec!("thread", "flag", THREAD, &["*"], ThreadToggleFlag),
        spec!("thread", "tags", THREAD, &["l"], ThreadEditTags),
        spec!("thread", "sender", THREAD, &["shift-f"], ThreadSender),
        spec!("thread", "toggle-mark", THREAD, &["t"], ThreadToggleMark),
        spec!("thread", "mark-all", THREAD, &["shift-t"], ThreadMarkAll),
        spec!("thread", "visual", THREAD, &["v"], ThreadVisual),
        spec!(
            "thread",
            "attachments",
            THREAD,
            &["shift-a"],
            ThreadAttachments
        ),
        spec!(
            "thread",
            "find",
            THREAD,
            &["/", "ctrl-f", "cmd-f"],
            ThreadFind
        ),
        spec!("thread", "reply", THREAD, &["r"], ThreadReply),
        spec!("thread", "reply-all", THREAD, &["shift-r"], ThreadReplyAll),
        spec!("thread", "forward", THREAD, &["f"], ThreadForward),
        spec!(
            "thread",
            "forward-attached",
            THREAD,
            &["alt-f"],
            ThreadForwardAttached
        ),
        spec!("thread", "edit-draft", THREAD, &["e"], ThreadEditDraft),
        spec!(
            "thread",
            "next-thread",
            THREAD,
            &["shift-j"],
            ThreadNextThread
        ),
        spec!(
            "thread",
            "prev-thread",
            THREAD,
            &["shift-k"],
            ThreadPrevThread
        ),
        spec!("thread", "close", THREAD, &["q", "escape"], ThreadClose),
        // Compose view (`[keys.compose]`)
        spec!(
            "compose",
            "send",
            COMPOSE_ANY,
            &["ctrl-enter", "cmd-enter"],
            ComposeSend
        ),
        spec!(
            "compose",
            "save",
            COMPOSE_ANY,
            &["ctrl-s", "cmd-s"],
            ComposeSaveDraft
        ),
        spec!("compose", "attach", COMPOSE_NORMAL, &["a"], ComposeAttach),
        spec!(
            "compose",
            "edit",
            COMPOSE_NORMAL,
            &["i", "enter"],
            ComposeEditBody
        ),
        spec!(
            "compose",
            "signature",
            COMPOSE_NORMAL,
            &["shift-s"],
            ComposeToggleSignature
        ),
        spec!(
            "compose",
            "external-editor",
            COMPOSE_NORMAL,
            &["shift-e"],
            ComposeExternalEditor
        ),
        spec!("compose", "close-tab", COMPOSE_NORMAL, &["q"], CloseTab),
    ]
}
