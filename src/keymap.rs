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

use gpui_kit::*;

mod bindings;
mod help;
mod key_syntax;
mod specs;
pub use bindings::{bind_keys_with_config, saved_search_keys};
pub use help::{HELP_SECTIONS, help_entry_matches};
pub use key_syntax::normalize_key_sequence;
use specs::configurable_specs;

actions!(
    app,
    [
        Quit,
        ToggleHelp,
        ConfirmOverlay,
        DismissOverlay,
        MenuDown,
        MenuUp,
        MenuSelect,
        CompleteAccept,
        CompleteNext,
        CompletePrev,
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
        FocusSidebar,
        ToggleSidebar,
        TogglePreview,
        TogglePerf,
        SaveCurrentSearch,
        ComposeNew,
    ]
);

actions!(
    sidebar,
    [
        SidebarDown,
        SidebarUp,
        SidebarOpen,
        SidebarOpenNewTab,
        SidebarNew,
        SidebarEdit,
        SidebarDelete,
        SidebarMoveUp,
        SidebarMoveDown,
        SidebarEscape,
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
        ListOpenTab,
        ListSearch,
        ListRefresh,
        ListArchive,
        ListSpam,
        ListDelete,
        ListToggleUnread,
        ListToggleFlag,
        ListEditTags,
        ListSender,
        ListToggleMark,
        ListMarkAll,
        ListVisual,
        ListClearMarks,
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
        ThreadDecrypt,
        ThreadToggleHtml,
        ThreadToggleQuotes,
        ThreadToggleSmallImages,
        ThreadToggleHeaders,
        ThreadToggleRecipients,
        ThreadArchive,
        ThreadSpam,
        ThreadDelete,
        ThreadToggleUnread,
        ThreadToggleFlag,
        ThreadEditTags,
        ThreadSender,
        ThreadToggleMark,
        ThreadMarkAll,
        ThreadVisual,
        ThreadAttachments,
        ThreadFind,
        FindEscape,
        ThreadReply,
        ThreadReplyAll,
        ThreadForward,
        ThreadForwardAttached,
        ThreadEditDraft,
        ThreadNextThread,
        ThreadPrevThread,
        ThreadClose,
        AttachDown,
        AttachUp,
        AttachOpen,
        AttachSave,
        AttachSaveAs,
        AttachSaveAll,
        AttachClose,
        AttachSelect1,
        AttachSelect2,
        AttachSelect3,
        AttachSelect4,
        AttachSelect5,
        AttachSelect6,
        AttachSelect7,
        AttachSelect8,
        AttachSelect9,
        AttachPreview,
        LightboxNext,
        LightboxPrev,
        LightboxOpen,
        LightboxSave,
        LightboxClose,
        LightboxZoomIn,
        LightboxZoomOut,
        LightboxFit,
        LightboxActualSize,
    ]
);

actions!(
    compose,
    [
        ComposeSend,
        ComposeSaveDraft,
        ComposeAttach,
        ComposeEditBody,
        ComposeToggleSignature,
        ComposeExternalEditor,
        ComposeEscape,
        ComposeNextField,
        ComposePrevField,
    ]
);

actions!(
    help,
    [
        HelpFocusFilter,
        HelpFilterEscape,
        HelpFilterDone,
        HelpScrollDown,
        HelpScrollUp,
        HelpPageDown,
        HelpPageUp
    ]
);

/// Opens the saved search `query` (bound to the search's `key`).
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = keymap, no_json)]
pub struct OpenSavedSearch {
    pub query: String,
}

/// Switches to the theme called `name` (`[display] theme`: "auto", "light",
/// "dark" or a scheme) and saves it, as the status bar's theme menu does.
#[derive(Clone, PartialEq, Debug, Action)]
#[action(namespace = keymap, no_json)]
pub struct SetTheme {
    pub name: String,
}

#[cfg(test)]
mod tests;
