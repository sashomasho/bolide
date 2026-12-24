//! The thread row context menu.

use crate::keymap;
use crate::mail::notmuch_db::ThreadRow;
use crate::menu::{self, MenuItem, MenuRequest, MenuRun};

use super::*;

impl ThreadListView {
    /// Right-click on row `ix`: on a marked row the menu acts on the marked
    /// threads; on any other row on that row alone (which it selects; marks stay).
    pub(super) fn open_row_menu(
        &mut self,
        ix: usize,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.threads.get(ix).cloned() else {
            return;
        };
        let on_marked = self.marked.contains(&row.id);
        if !on_marked {
            self.select_index(ix, cx);
        }
        let targets: Vec<ThreadRow> = if on_marked {
            self.target_rows().into_iter().cloned().collect()
        } else {
            vec![row.clone()]
        };
        let ids: Vec<String> = targets.iter().map(|t| t.id.clone()).collect();
        let has = |tag: &str| targets.iter().any(|t| t.tags.iter().any(|x| x == tag));
        let all = |tag: &str| targets.iter().all(|t| t.tags.iter().any(|x| x == tag));
        let n = if targets.len() > 1 {
            format!(" ({} threads)", targets.len())
        } else {
            String::new()
        };

        let weak = cx.entity().downgrade();
        let focus = self.focus_handle.clone();
        let key = |action: &dyn Action| menu::shortcut(window, action, Some(&focus));
        // Runs `f` on the list with the menu's threads as the targets.
        let run = |f: fn(&mut Self, &mut Context<Self>)| {
            let (weak, ids) = (weak.clone(), ids.clone());
            MenuRun::new(move |_, cx| {
                let _ = weak.update(cx, |this, cx| {
                    this.menu_targets = Some(ids.clone());
                    f(this, cx);
                    this.menu_targets = None;
                });
            })
        };
        // Runs `f` on the list with the right-clicked thread's current index.
        let on_row = |f: fn(&mut Self, usize, &mut Context<Self>)| {
            let (weak, id) = (weak.clone(), row.id.clone());
            MenuRun::new(move |_, cx| {
                let _ = weak.update(cx, |this, cx| {
                    if let Some(ix) = this.threads.iter().position(|r| r.id == id) {
                        f(this, ix, cx);
                    }
                });
            })
        };
        let copy = |what: &'static str, text: String| {
            let weak = weak.clone();
            MenuRun::new(move |_, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                let _ = weak.update(cx, |_, cx| {
                    cx.emit(ThreadListEvent::Toast(
                        format!("Copied {what}: {text}"),
                        false,
                    ))
                });
            })
        };
        let item = |icon, label: String, shortcut, run| MenuItem::Item {
            icon,
            label,
            shortcut,
            enabled: true,
            run,
        };

        let mut items = vec![
            item(
                "external-link",
                "Open".into(),
                key(&keymap::ListOpen),
                on_row(|this, ix, cx| this.open_thread_at(ix, false, cx)),
            ),
            item(
                "app-window",
                "Open in tab".into(),
                key(&keymap::ListOpenTab),
                on_row(|this, ix, cx| this.open_thread_at(ix, true, cx)),
            ),
            item(
                "user-search",
                "More from sender".into(),
                key(&keymap::ListSender),
                on_row(|this, ix, cx| {
                    if let Some(row) = this.threads.get(ix) {
                        cx.emit(ThreadListEvent::SearchSender {
                            thread_id: row.id.clone(),
                        });
                    }
                }),
            ),
            MenuItem::Separator,
            item(
                if has("inbox") { "archive" } else { "inbox" },
                format!(
                    "{}{n}",
                    if has("inbox") {
                        "Archive"
                    } else {
                        "Back to inbox"
                    }
                ),
                key(&keymap::ListArchive),
                run(Self::archive),
            ),
            item(
                "shield-alert",
                format!("{}{n}", if all("spam") { "Not spam" } else { "Spam" }),
                key(&keymap::ListSpam),
                run(Self::spam),
            ),
            item(
                "trash",
                format!("{}{n}", if all("deleted") { "Undelete" } else { "Delete" }),
                key(&keymap::ListDelete),
                run(Self::delete),
            ),
            MenuItem::Separator,
            item(
                if has("unread") { "mail-open" } else { "mail" },
                format!(
                    "{}{n}",
                    if has("unread") {
                        "Mark read"
                    } else {
                        "Mark unread"
                    }
                ),
                key(&keymap::ListToggleUnread),
                run(Self::toggle_unread),
            ),
            item(
                "star",
                format!("{}{n}", if has("flagged") { "Unflag" } else { "Flag" }),
                key(&keymap::ListToggleFlag),
                run(Self::toggle_flag),
            ),
            item(
                "tag",
                format!("Edit tags…{n}"),
                key(&keymap::ListEditTags),
                run(Self::edit_tags_on_targets),
            ),
            MenuItem::Separator,
            item(
                if on_marked { "square-check" } else { "square" },
                if on_marked { "Unmark" } else { "Mark" }.into(),
                key(&keymap::ListToggleMark),
                on_row(|this, ix, cx| this.toggle_mark_at(ix, false, cx)),
            ),
        ];
        if !self.marked.is_empty() {
            items.push(item(
                "x",
                "Clear marks".into(),
                key(&keymap::ListClearMarks),
                run(Self::clear_marks),
            ));
        }
        items.extend([
            MenuItem::Separator,
            item(
                "copy",
                "Copy subject".into(),
                None,
                copy("subject", row.subject.clone()),
            ),
            item(
                "fingerprint-pattern",
                "Copy thread query".into(),
                None,
                copy("query", format!("thread:{}", row.id)),
            ),
        ]);

        let header = if on_marked && targets.len() > 1 {
            format!("{} threads marked", targets.len())
        } else {
            row.subject.clone()
        };
        cx.emit(ThreadListEvent::OpenContextMenu(MenuRequest {
            position,
            header: Some(header),
            items: menu::tidy(items),
        }));
    }
}
