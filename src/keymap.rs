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
use crate::config::AppConfig;
use gpui_kit::*;
use std::collections::HashSet;
use std::rc::Rc;

mod help;
mod key_syntax;
mod specs;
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

/// A saved search's shortcut, as bound.
#[derive(Clone, Debug, PartialEq)]
pub struct SearchKey {
    /// Normalized key sequence (`KeyBinding::load` syntax).
    pub key: String,
    pub name: String,
    pub query: String,
}

/// The saved searches' shortcuts that can be bound, and problems with the
/// others: an invalid key, one two searches share, or one clashing with a
/// key in `taken` (the same keys, or one starting the other, as `g` and
/// `g i`, which would leave the longer one waiting on a timeout).
pub fn saved_search_keys(
    config: &AppConfig,
    taken: &[(String, String)],
) -> (Vec<SearchKey>, Vec<String>) {
    let clash = |a: &str, b: &str| {
        a == b || b.starts_with(&format!("{a} ")) || a.starts_with(&format!("{b} "))
    };
    let mut keys: Vec<SearchKey> = Vec::new();
    let mut errors = Vec::new();
    for s in &config.searches {
        let Some(raw) = s.key.as_deref() else {
            continue;
        };
        let key = match normalize_key_sequence(raw) {
            Ok(k) => k,
            Err(e) => {
                errors.push(format!("searches \"{}\" key `{raw}`: {e}", s.name));
                continue;
            }
        };
        if let Some(other) = keys.iter().find(|k| clash(&k.key, &key)) {
            errors.push(format!(
                "searches \"{}\" key `{raw}` clashes with the key of \"{}\"",
                s.name, other.name
            ));
        } else if let Some((_, action)) = taken.iter().find(|(k, _)| clash(k, &key)) {
            errors.push(format!(
                "searches \"{}\" key `{raw}` clashes with `{action}`",
                s.name
            ));
        } else {
            keys.push(SearchKey {
                key,
                name: s.name.clone(),
                query: s.query.clone(),
            });
        }
    }
    (keys, errors)
}

/// Register keybindings across GPUI key contexts, applying any `[keys.*]`
/// overrides from `config` and returning validation errors (if any).
pub fn bind_keys_with_config(cx: &mut App, config: &AppConfig) -> Vec<String> {
    let specs = configurable_specs();
    let mut errors = Vec::new();
    let mut bindings = Vec::new();
    // Keys of the configurable actions, for saved-search key clashes.
    let mut taken: Vec<(String, String)> = Vec::new();

    // Check for unknown action names in `[keys.<scope>]` so typos are reported.
    let known: HashSet<(&str, &str)> = specs.iter().map(|s| (s.scope, s.name)).collect();
    for (scope, actions) in &config.keys {
        for action in actions.keys() {
            if !known.contains(&(scope.as_str(), action.as_str())) {
                errors.push(format!("Unknown keybinding `[keys.{scope}] {action}`"));
            }
        }
    }

    for spec in &specs {
        let override_keys = config.keys.get(spec.scope).and_then(|m| m.get(spec.name));

        let keys: Vec<String> = match override_keys {
            Some(user_keys) => {
                let mut parsed = Vec::with_capacity(user_keys.len());
                for raw in user_keys {
                    match normalize_key_sequence(raw) {
                        Ok(norm) => parsed.push(norm),
                        Err(e) => {
                            errors.push(format!("`[keys.{}] {}`: {e}", spec.scope, spec.name))
                        }
                    }
                }
                parsed
            }
            None => spec.defaults.iter().map(|s| (*s).to_string()).collect(),
        };

        for key in keys {
            taken.push((key.clone(), format!("[keys.{}] {}", spec.scope, spec.name)));
            for &context in spec.contexts {
                let predicate = context.map(|ctx| {
                    Rc::new(
                        KeyBindingContextPredicate::parse(ctx)
                            .expect("static key context must parse"),
                    )
                });
                match KeyBinding::load(&key, (spec.action)(), predicate, false, None, cx) {
                    Ok(binding) => bindings.push(binding),
                    Err(err) => {
                        errors.push(format!(
                            "`[keys.{}] {}` invalid key `{key}`: {err}",
                            spec.scope, spec.name
                        ));
                        break;
                    }
                }
            }
        }
    }

    // Vim-style `g t` / `g T` tab switching when `next-tab`/`prev-tab` aren't overridden.
    if config
        .keys
        .get("global")
        .and_then(|m| m.get("next-tab"))
        .is_none()
    {
        bindings.push(KeyBinding::new("g t", NextTab, Some("ThreadList")));
        bindings.push(KeyBinding::new("g t", NextTab, Some("ThreadView")));
        bindings.push(KeyBinding::new("g t", NextTab, Some("ComposeNormal")));
    }
    if config
        .keys
        .get("global")
        .and_then(|m| m.get("prev-tab"))
        .is_none()
    {
        bindings.push(KeyBinding::new("g shift-t", PrevTab, Some("ThreadList")));
        bindings.push(KeyBinding::new("g shift-t", PrevTab, Some("ThreadView")));
        bindings.push(KeyBinding::new("g shift-t", PrevTab, Some("ComposeNormal")));
    }

    // Saved-search keys, in the panes (not while typing in a text field).
    for (key, action) in [("g t", "next-tab"), ("g shift-t", "prev-tab")] {
        taken.push((key.to_string(), format!("[keys.global] {action}")));
    }
    let (search_keys, search_errors) = saved_search_keys(config, &taken);
    errors.extend(search_errors);
    for sk in search_keys {
        for ctx in ["ThreadList", "ThreadView", "Sidebar", "ComposeNormal"] {
            let predicate = KeyBindingContextPredicate::parse(ctx).map(Rc::new).ok();
            let action = Box::new(OpenSavedSearch {
                query: sk.query.clone(),
            });
            match KeyBinding::load(&sk.key, action, predicate, false, None, cx) {
                Ok(binding) => bindings.push(binding),
                Err(err) => {
                    errors.push(format!("searches \"{}\" key `{}`: {err}", sk.name, sk.key));
                    break;
                }
            }
        }
    }

    // Fixed modal, query-bar, and selection bindings (always active).
    bindings.extend([
        // `HelpOverlay` is the list only, so letters typed in the filter stay text.
        KeyBinding::new("escape", DismissOverlay, Some("HelpOverlay")),
        KeyBinding::new("q", DismissOverlay, Some("HelpOverlay")),
        KeyBinding::new("?", DismissOverlay, Some("HelpOverlay")),
        KeyBinding::new("/", HelpFocusFilter, Some("HelpOverlay")),
        KeyBinding::new("j", HelpScrollDown, Some("HelpOverlay")),
        KeyBinding::new("down", HelpScrollDown, Some("HelpOverlay")),
        KeyBinding::new("k", HelpScrollUp, Some("HelpOverlay")),
        KeyBinding::new("up", HelpScrollUp, Some("HelpOverlay")),
        KeyBinding::new("space", HelpPageDown, Some("HelpOverlay")),
        KeyBinding::new("pagedown", HelpPageDown, Some("HelpOverlay")),
        KeyBinding::new("shift-space", HelpPageUp, Some("HelpOverlay")),
        KeyBinding::new("pageup", HelpPageUp, Some("HelpOverlay")),
        KeyBinding::new("escape", HelpFilterEscape, Some("HelpFilter")),
        KeyBinding::new("down", HelpFilterDone, Some("HelpFilter > Input")),
        KeyBinding::new("escape", DismissOverlay, Some("TagPrompt")),
        KeyBinding::new("tab", CompleteAccept, Some("TagPrompt > Input")),
        KeyBinding::new("down", CompleteNext, Some("TagPrompt > Input")),
        KeyBinding::new("ctrl-n", CompleteNext, Some("TagPrompt > Input")),
        KeyBinding::new("up", CompletePrev, Some("TagPrompt > Input")),
        KeyBinding::new("ctrl-p", CompletePrev, Some("TagPrompt > Input")),
        KeyBinding::new("shift-tab", CompletePrev, Some("TagPrompt > Input")),
        KeyBinding::new("escape", DismissOverlay, Some("SearchEditor")),
        KeyBinding::new("j", MenuDown, Some("ContextMenu")),
        KeyBinding::new("down", MenuDown, Some("ContextMenu")),
        KeyBinding::new("k", MenuUp, Some("ContextMenu")),
        KeyBinding::new("up", MenuUp, Some("ContextMenu")),
        KeyBinding::new("enter", MenuSelect, Some("ContextMenu")),
        KeyBinding::new("escape", DismissOverlay, Some("ContextMenu")),
        KeyBinding::new("q", DismissOverlay, Some("ContextMenu")),
        KeyBinding::new("enter", ConfirmOverlay, Some("ConfirmUndo")),
        KeyBinding::new("y", ConfirmOverlay, Some("ConfirmUndo")),
        KeyBinding::new("escape", DismissOverlay, Some("ConfirmUndo")),
        KeyBinding::new("n", DismissOverlay, Some("ConfirmUndo")),
        KeyBinding::new("q", DismissOverlay, Some("ConfirmUndo")),
        KeyBinding::new("enter", ConfirmOverlay, Some("ConfirmDelete")),
        KeyBinding::new("y", ConfirmOverlay, Some("ConfirmDelete")),
        KeyBinding::new("escape", DismissOverlay, Some("ConfirmDelete")),
        KeyBinding::new("n", DismissOverlay, Some("ConfirmDelete")),
        KeyBinding::new("q", DismissOverlay, Some("ConfirmDelete")),
        KeyBinding::new("enter", ConfirmOverlay, Some("ConfirmBulk")),
        KeyBinding::new("y", ConfirmOverlay, Some("ConfirmBulk")),
        KeyBinding::new("escape", DismissOverlay, Some("ConfirmBulk")),
        KeyBinding::new("n", DismissOverlay, Some("ConfirmBulk")),
        KeyBinding::new("q", DismissOverlay, Some("ConfirmBulk")),
        KeyBinding::new("enter", ConfirmOverlay, Some("ConfirmAttachment")),
        KeyBinding::new("y", ConfirmOverlay, Some("ConfirmAttachment")),
        KeyBinding::new("escape", DismissOverlay, Some("ConfirmAttachment")),
        KeyBinding::new("n", DismissOverlay, Some("ConfirmAttachment")),
        KeyBinding::new("q", DismissOverlay, Some("ConfirmAttachment")),
        KeyBinding::new("j", AttachDown, Some("AttachmentBar")),
        KeyBinding::new("down", AttachDown, Some("AttachmentBar")),
        KeyBinding::new("k", AttachUp, Some("AttachmentBar")),
        KeyBinding::new("up", AttachUp, Some("AttachmentBar")),
        KeyBinding::new("enter", AttachOpen, Some("AttachmentBar")),
        KeyBinding::new("o", AttachOpen, Some("AttachmentBar")),
        KeyBinding::new("v", AttachPreview, Some("AttachmentBar")),
        KeyBinding::new("space", AttachPreview, Some("AttachmentBar")),
        KeyBinding::new("s", AttachSave, Some("AttachmentBar")),
        KeyBinding::new("a", AttachSaveAs, Some("AttachmentBar")),
        KeyBinding::new("shift-s", AttachSaveAll, Some("AttachmentBar")),
        KeyBinding::new("escape", AttachClose, Some("AttachmentBar")),
        KeyBinding::new("q", AttachClose, Some("AttachmentBar")),
        KeyBinding::new("shift-a", AttachClose, Some("AttachmentBar")),
        KeyBinding::new("1", AttachSelect1, Some("AttachmentBar")),
        KeyBinding::new("2", AttachSelect2, Some("AttachmentBar")),
        KeyBinding::new("3", AttachSelect3, Some("AttachmentBar")),
        KeyBinding::new("4", AttachSelect4, Some("AttachmentBar")),
        KeyBinding::new("5", AttachSelect5, Some("AttachmentBar")),
        KeyBinding::new("6", AttachSelect6, Some("AttachmentBar")),
        KeyBinding::new("7", AttachSelect7, Some("AttachmentBar")),
        KeyBinding::new("8", AttachSelect8, Some("AttachmentBar")),
        KeyBinding::new("9", AttachSelect9, Some("AttachmentBar")),
        KeyBinding::new("right", LightboxNext, Some("Lightbox")),
        KeyBinding::new("l", LightboxNext, Some("Lightbox")),
        KeyBinding::new("j", LightboxNext, Some("Lightbox")),
        KeyBinding::new("n", LightboxNext, Some("Lightbox")),
        KeyBinding::new("space", LightboxNext, Some("Lightbox")),
        KeyBinding::new("left", LightboxPrev, Some("Lightbox")),
        KeyBinding::new("h", LightboxPrev, Some("Lightbox")),
        KeyBinding::new("k", LightboxPrev, Some("Lightbox")),
        KeyBinding::new("p", LightboxPrev, Some("Lightbox")),
        KeyBinding::new("shift-space", LightboxPrev, Some("Lightbox")),
        KeyBinding::new("enter", LightboxOpen, Some("Lightbox")),
        KeyBinding::new("o", LightboxOpen, Some("Lightbox")),
        KeyBinding::new("s", LightboxSave, Some("Lightbox")),
        KeyBinding::new("escape", LightboxClose, Some("Lightbox")),
        KeyBinding::new("q", LightboxClose, Some("Lightbox")),
        // Before the global Ctrl zoom: in the lightbox it zooms the image.
        KeyBinding::new("+", LightboxZoomIn, Some("Lightbox")),
        KeyBinding::new("=", LightboxZoomIn, Some("Lightbox")),
        KeyBinding::new("shift-=", LightboxZoomIn, Some("Lightbox")),
        KeyBinding::new("ctrl-=", LightboxZoomIn, Some("Lightbox")),
        KeyBinding::new("ctrl-+", LightboxZoomIn, Some("Lightbox")),
        KeyBinding::new("ctrl-shift-=", LightboxZoomIn, Some("Lightbox")),
        KeyBinding::new("-", LightboxZoomOut, Some("Lightbox")),
        KeyBinding::new("ctrl--", LightboxZoomOut, Some("Lightbox")),
        KeyBinding::new("0", LightboxFit, Some("Lightbox")),
        KeyBinding::new("ctrl-0", LightboxFit, Some("Lightbox")),
        KeyBinding::new("1", LightboxActualSize, Some("Lightbox")),
        KeyBinding::new("ctrl-c", CopySelection, Some("BlitzMailView")),
        KeyBinding::new("cmd-c", CopySelection, Some("BlitzMailView")),
        KeyBinding::new("escape", QueryEscape, Some("QueryBar")),
        KeyBinding::new("ctrl-l", ListSearch, Some("QueryBar")),
        KeyBinding::new("cmd-l", ListSearch, Some("QueryBar")),
        KeyBinding::new("tab", CompleteAccept, Some("QueryBar > Input")),
        KeyBinding::new("down", CompleteNext, Some("QueryBar > Input")),
        KeyBinding::new("ctrl-n", CompleteNext, Some("QueryBar > Input")),
        KeyBinding::new("up", CompletePrev, Some("QueryBar > Input")),
        KeyBinding::new("ctrl-p", CompletePrev, Some("QueryBar > Input")),
        KeyBinding::new("shift-tab", CompletePrev, Some("QueryBar > Input")),
        KeyBinding::new("escape", FindEscape, Some("FindBar")),
        KeyBinding::new("ctrl-f", ThreadFind, Some("FindBar")),
        KeyBinding::new("cmd-f", ThreadFind, Some("FindBar")),
        // Compose input/field navigation, address completion, and confirm modals.
        KeyBinding::new("escape", ComposeEscape, Some("ComposeView > Input")),
        KeyBinding::new("tab", ComposeNextField, Some("ComposeHeaderField > Input")),
        KeyBinding::new(
            "shift-tab",
            ComposePrevField,
            Some("ComposeHeaderField > Input"),
        ),
        KeyBinding::new("tab", CompleteAccept, Some("ComposeAddressField > Input")),
        KeyBinding::new(
            "shift-tab",
            ComposePrevField,
            Some("ComposeAddressField > Input"),
        ),
        KeyBinding::new("down", CompleteNext, Some("ComposeAddressField > Input")),
        KeyBinding::new("ctrl-n", CompleteNext, Some("ComposeAddressField > Input")),
        KeyBinding::new("up", CompletePrev, Some("ComposeAddressField > Input")),
        KeyBinding::new("ctrl-p", CompletePrev, Some("ComposeAddressField > Input")),
        KeyBinding::new("enter", ConfirmOverlay, Some("ConfirmCompose")),
        KeyBinding::new("y", ConfirmOverlay, Some("ConfirmCompose")),
        KeyBinding::new("escape", DismissOverlay, Some("ConfirmCompose")),
        KeyBinding::new("n", DismissOverlay, Some("ConfirmCompose")),
        KeyBinding::new("q", DismissOverlay, Some("ConfirmCompose")),
    ]);

    cx.bind_keys(bindings);
    errors
}

#[cfg(test)]
mod tests;
