//! Marking messages (visual mode, mark-all) and tag actions on the marked or focused ones.

use std::collections::HashSet;

use super::*;

impl ThreadView {
    pub(super) fn toggle_archive_thread(&mut self, cx: &mut Context<Self>) {
        let in_inbox = self
            .messages
            .iter()
            .any(|m| m.meta.tags.iter().any(|t| t == "inbox"));
        let (add, remove, label) = if in_inbox {
            (
                Vec::new(),
                vec!["inbox".to_string()],
                "Archived".to_string(),
            )
        } else {
            (
                vec!["inbox".to_string()],
                Vec::new(),
                "Moved to inbox".to_string(),
            )
        };
        cx.emit(ThreadViewEvent::MutateThreadTags {
            thread_id: self.thread_id.clone(),
            add,
            remove,
            label,
        });
    }

    pub(super) fn toggle_exclude_tag_thread(
        &mut self,
        tag: &str,
        add_label: &str,
        remove_label: &str,
        cx: &mut Context<Self>,
    ) {
        let has_tag = self
            .messages
            .iter()
            .any(|m| m.meta.tags.iter().any(|t| t == tag));
        let (add, remove, label) = if has_tag {
            (Vec::new(), vec![tag.to_string()], remove_label.to_string())
        } else {
            (
                vec![tag.to_string()],
                vec!["inbox".to_string()],
                add_label.to_string(),
            )
        };
        cx.emit(ThreadViewEvent::MutateThreadTags {
            thread_id: self.thread_id.clone(),
            add,
            remove,
            label,
        });
    }

    pub(super) fn clear_marks(&mut self, cx: &mut Context<Self>) {
        if !self.marked.is_empty() || self.visual.is_some() {
            self.marked.clear();
            self.visual = None;
            cx.notify();
        }
    }

    pub(super) fn mark_range(&mut self, a: usize, b: usize, base: &HashSet<String>) {
        if self.messages.is_empty() {
            return;
        }
        let mut next = base.clone();
        let lo = a.min(b).min(self.messages.len() - 1);
        let hi = a.max(b).min(self.messages.len() - 1);
        for slot in &self.messages[lo..=hi] {
            next.insert(slot.meta.id.clone());
        }
        self.marked = next;
    }

    pub(super) fn toggle_mark_at(&mut self, index: usize, advance: bool, cx: &mut Context<Self>) {
        let Some(slot) = self.messages.get(index) else {
            return;
        };
        self.visual = None;
        let id = slot.meta.id.clone();
        if !self.marked.remove(&id) {
            self.marked.insert(id);
        }
        if advance && index + 1 < self.messages.len() {
            self.set_focus(index + 1, true, cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn toggle_mark_all(&mut self, cx: &mut Context<Self>) {
        self.visual = None;
        if self.messages.is_empty() {
            return;
        }
        let all_marked = self
            .messages
            .iter()
            .all(|s| self.marked.contains(&s.meta.id));
        if all_marked {
            self.marked.clear();
        } else {
            self.marked = self.messages.iter().map(|s| s.meta.id.clone()).collect();
        }
        cx.notify();
    }

    pub(super) fn toggle_visual(&mut self, cx: &mut Context<Self>) {
        if self.messages.is_empty() {
            return;
        }
        if self.visual.take().is_some() {
            cx.notify();
            return;
        }
        let base = self.marked.clone();
        let anchor = self.focused_index.min(self.messages.len() - 1);
        self.mark_range(anchor, anchor, &base);
        self.visual = Some((anchor, base));
        cx.notify();
    }

    pub(super) fn target_messages(&self) -> Vec<&MessageSlot> {
        if let Some(ids) = &self.menu_targets {
            return self
                .messages
                .iter()
                .filter(|s| ids.contains(&s.meta.id))
                .collect();
        }
        if !self.marked.is_empty() {
            let slots: Vec<&MessageSlot> = self
                .messages
                .iter()
                .filter(|s| self.marked.contains(&s.meta.id))
                .collect();
            if !slots.is_empty() {
                return slots;
            }
        }
        self.messages.get(self.focused_index).into_iter().collect()
    }

    pub(super) fn toggle_tag_on_target_messages(
        &mut self,
        tag: &str,
        add_label: &str,
        remove_label: &str,
        cx: &mut Context<Self>,
    ) {
        let targets = self.target_messages();
        if targets.is_empty() {
            return;
        }
        let n = targets.len();
        let any_has = targets.iter().any(|s| s.meta.tags.iter().any(|t| t == tag));
        let message_ids: Vec<String> = targets.iter().map(|s| s.meta.id.clone()).collect();
        let (add, remove, base_label) = if any_has {
            (Vec::new(), vec![tag.to_string()], remove_label)
        } else {
            (vec![tag.to_string()], Vec::new(), add_label)
        };
        let label = if n > 1 {
            format!("{base_label} ({n} messages)")
        } else {
            base_label.to_string()
        };
        if self.visual.take().is_some() {
            cx.notify();
        }
        cx.emit(ThreadViewEvent::MutateMessagesTags {
            thread_id: self.thread_id.clone(),
            message_ids,
            add,
            remove,
            label,
        });
    }

    pub(super) fn edit_tags_on_target_messages(&mut self, cx: &mut Context<Self>) {
        let targets = self.target_messages();
        if targets.is_empty() {
            return;
        }
        let n = targets.len();
        let message_ids: Vec<String> = targets.iter().map(|s| s.meta.id.clone()).collect();
        let mut tag_set: HashSet<String> = HashSet::new();
        for slot in &targets {
            for t in &slot.meta.tags {
                tag_set.insert(t.clone());
            }
        }
        let mut current_tags: Vec<String> = tag_set.into_iter().collect();
        current_tags.sort();
        let (title, subtitle) = if n == 1 {
            (
                "Edit message tags".to_string(),
                targets[0].meta.from.clone(),
            )
        } else {
            (
                format!("Edit tags ({n} messages)"),
                format!("{n} marked messages"),
            )
        };
        if self.visual.take().is_some() {
            cx.notify();
        }
        cx.emit(ThreadViewEvent::PromptMessagesTags {
            thread_id: self.thread_id.clone(),
            message_ids,
            title,
            subtitle,
            current_tags,
        });
    }

    pub(super) fn toggle_unread_targets(&mut self, cx: &mut Context<Self>) {
        self.toggle_tag_on_target_messages("unread", "Marked unread", "Marked read", cx);
    }

    pub(super) fn toggle_flag_targets(&mut self, cx: &mut Context<Self>) {
        self.toggle_tag_on_target_messages("flagged", "Flagged", "Unflagged", cx);
    }

    pub(super) fn spam_thread(&mut self, cx: &mut Context<Self>) {
        self.toggle_exclude_tag_thread("spam", "Marked thread spam", "Removed spam", cx);
    }

    pub(super) fn delete_thread(&mut self, cx: &mut Context<Self>) {
        self.toggle_exclude_tag_thread("deleted", "Marked thread deleted", "Undeleted thread", cx);
    }
}
