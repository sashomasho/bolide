//! Marking rows (visual mode, mark-all) and tag actions on the marked or selected threads.

use crate::mail::notmuch_db::ThreadRow;
use std::collections::HashSet;

use super::*;

/// Minimum batch size that always prompts for confirmation before mutating.
const BULK_CONFIRM_THRESHOLD: usize = 500;

impl ThreadListView {
    pub(super) fn clear_marks(&mut self, cx: &mut Context<Self>) {
        if !self.marked.is_empty() || self.visual.is_some() {
            self.marked.clear();
            self.visual = None;
            cx.notify();
        }
    }

    pub(super) fn escape_marks(&mut self, cx: &mut Context<Self>) {
        if self.visual.take().is_some() {
            cx.notify();
        } else if !self.marked.is_empty() {
            self.marked.clear();
            cx.notify();
        }
    }

    pub(super) fn mark_range(&mut self, a: usize, b: usize, base: &HashSet<String>) {
        if self.threads.is_empty() {
            return;
        }
        let mut next = base.clone();
        let lo = a.min(b).min(self.threads.len() - 1);
        let hi = a.max(b).min(self.threads.len() - 1);
        for row in &self.threads[lo..=hi] {
            next.insert(row.id.clone());
        }
        self.marked = next;
    }

    pub(super) fn toggle_mark_at(&mut self, index: usize, advance: bool, cx: &mut Context<Self>) {
        let Some(row) = self.threads.get(index) else {
            return;
        };
        self.visual = None;
        let id = row.id.clone();
        if !self.marked.remove(&id) {
            self.marked.insert(id);
        }
        if advance && index + 1 < self.threads.len() {
            self.select_index(index + 1, cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn toggle_mark_all(&mut self, cx: &mut Context<Self>) {
        self.visual = None;
        if self.threads.is_empty() {
            return;
        }
        let all_marked = self.threads.iter().all(|r| self.marked.contains(&r.id));
        if all_marked {
            self.marked.clear();
        } else {
            self.marked = self.threads.iter().map(|r| r.id.clone()).collect();
        }
        cx.notify();
    }

    pub(super) fn toggle_visual(&mut self, cx: &mut Context<Self>) {
        if self.threads.is_empty() {
            return;
        }
        if self.visual.take().is_some() {
            cx.notify();
            return;
        }
        let base = self.marked.clone();
        let anchor = self.selected_index.min(self.threads.len() - 1);
        self.mark_range(anchor, anchor, &base);
        self.visual = Some((anchor, base));
        cx.notify();
    }

    /// Active targets for tag actions: all marked threads in list order when
    /// any are marked, otherwise the currently focused thread.
    pub(super) fn target_rows(&self) -> Vec<&ThreadRow> {
        if let Some(ids) = &self.menu_targets {
            return self
                .threads
                .iter()
                .filter(|r| ids.contains(&r.id))
                .collect();
        }
        if !self.marked.is_empty() {
            let rows: Vec<&ThreadRow> = self
                .threads
                .iter()
                .filter(|r| self.marked.contains(&r.id))
                .collect();
            if !rows.is_empty() {
                return rows;
            }
        }
        self.threads.get(self.selected_index).into_iter().collect()
    }

    pub(super) fn archive(&mut self, cx: &mut Context<Self>) {
        self.toggle_tag_on_targets("inbox", "Moved to inbox", "Archived", true, cx);
    }

    pub(super) fn spam(&mut self, cx: &mut Context<Self>) {
        self.toggle_exclude_tag_on_targets("spam", "Marked spam", "Removed spam", cx);
    }

    pub(super) fn delete(&mut self, cx: &mut Context<Self>) {
        self.toggle_exclude_tag_on_targets("deleted", "Marked deleted", "Undeleted", cx);
    }

    pub(super) fn toggle_unread(&mut self, cx: &mut Context<Self>) {
        self.toggle_tag_on_targets("unread", "Marked unread", "Marked read", false, cx);
    }

    pub(super) fn toggle_flag(&mut self, cx: &mut Context<Self>) {
        self.toggle_tag_on_targets("flagged", "Flagged", "Unflagged", false, cx);
    }

    pub(super) fn toggle_tag_on_targets(
        &mut self,
        tag: &str,
        add_label: &str,
        remove_label: &str,
        advance_on_remove: bool,
        cx: &mut Context<Self>,
    ) {
        let targets = self.target_rows();
        if targets.is_empty() {
            return;
        }
        let bulk = !self.marked.is_empty();
        let n = targets.len();
        let any_has = targets.iter().any(|r| r.tags.iter().any(|t| t == tag));
        let thread_ids: Vec<String> = targets.iter().map(|r| r.id.clone()).collect();
        let (add, remove, base_label) = if any_has {
            (Vec::new(), vec![tag.to_string()], remove_label)
        } else {
            (vec![tag.to_string()], Vec::new(), add_label)
        };
        let label = if n > 1 {
            format!("{base_label} ({n} threads)")
        } else {
            base_label.to_string()
        };
        let confirm =
            (n >= BULK_CONFIRM_THRESHOLD).then(|| (format!("{base_label} {n} threads?"), false));
        let ended_visual = self.visual.take().is_some();
        cx.emit(ThreadListEvent::MutateThreadsTags {
            thread_ids,
            add,
            remove,
            label,
            confirm,
        });
        if !bulk && any_has && advance_on_remove {
            self.move_by(1, cx);
        } else if ended_visual {
            cx.notify();
        }
    }

    pub(super) fn toggle_exclude_tag_on_targets(
        &mut self,
        tag: &str,
        add_label: &str,
        remove_label: &str,
        cx: &mut Context<Self>,
    ) {
        let targets = self.target_rows();
        if targets.is_empty() {
            return;
        }
        let bulk = !self.marked.is_empty();
        let n = targets.len();
        let all_have = targets.iter().all(|r| r.tags.iter().any(|t| t == tag));
        let thread_ids: Vec<String> = targets.iter().map(|r| r.id.clone()).collect();
        let (add, remove, base_label) = if all_have {
            (Vec::new(), vec![tag.to_string()], remove_label)
        } else {
            (vec![tag.to_string()], vec!["inbox".to_string()], add_label)
        };
        let label = if n > 1 {
            format!("{base_label} ({n} threads)")
        } else {
            base_label.to_string()
        };
        let confirm = if n > 1 {
            let prompt = if all_have {
                format!("{remove_label} on {n} threads?")
            } else {
                format!("{add_label} on {n} threads?")
            };
            Some((prompt, !all_have))
        } else {
            None
        };
        let ended_visual = self.visual.take().is_some();
        cx.emit(ThreadListEvent::MutateThreadsTags {
            thread_ids,
            add,
            remove,
            label,
            confirm,
        });
        if !bulk && !all_have {
            self.move_by(1, cx);
        } else if ended_visual {
            cx.notify();
        }
    }

    pub(super) fn edit_tags_on_targets(&mut self, cx: &mut Context<Self>) {
        let targets = self.target_rows();
        if targets.is_empty() {
            return;
        }
        let n = targets.len();
        let thread_ids: Vec<String> = targets.iter().map(|r| r.id.clone()).collect();
        let mut tag_set: HashSet<String> = HashSet::new();
        for row in &targets {
            for t in &row.tags {
                tag_set.insert(t.clone());
            }
        }
        let mut current_tags: Vec<String> = tag_set.into_iter().collect();
        current_tags.sort();
        let (title, subtitle) = if n == 1 {
            ("Edit thread tags".to_string(), targets[0].subject.clone())
        } else {
            (
                format!("Edit tags ({n} threads)"),
                format!("{n} marked threads"),
            )
        };
        if self.visual.take().is_some() {
            cx.notify();
        }
        cx.emit(ThreadListEvent::PromptThreadsTags {
            thread_ids,
            title,
            subtitle,
            current_tags,
        });
    }
}
