//! Keyboard navigation: the visible rows, moving the cursor, opening and folding groups.

use crate::config::SavedSearch;

use super::*;

impl SidebarView {
    pub(super) fn visible_rows(&self) -> Vec<SidebarRow> {
        let mut rows = Vec::new();
        for (ix, entry) in self.entries.iter().enumerate() {
            let group = entry
                .group
                .as_deref()
                .map(str::trim)
                .filter(|g| !g.is_empty());
            if let Some(g) = group {
                let prev_group = ix
                    .checked_sub(1)
                    .and_then(|p| self.entries.get(p))
                    .and_then(|e| e.group.as_deref())
                    .map(str::trim);
                if prev_group != Some(g) {
                    let members: Vec<usize> = self
                        .entries
                        .iter()
                        .enumerate()
                        .filter_map(|(j, e)| {
                            (e.group.as_deref().map(str::trim) == Some(g)).then_some(j)
                        })
                        .collect();
                    rows.push(SidebarRow::Group {
                        name: g.to_string(),
                        members,
                    });
                }
                if !self.collapsed_groups.contains(g) {
                    rows.push(SidebarRow::Entry(ix));
                }
            } else {
                rows.push(SidebarRow::Entry(ix));
            }
        }
        rows
    }

    pub fn toggle_group_by_name(&mut self, group: &str, cx: &mut Context<Self>) {
        self.toggle_group(group, cx);
    }

    pub(super) fn toggle_group(&mut self, group: &str, cx: &mut Context<Self>) {
        if !self.collapsed_groups.remove(group) {
            self.collapsed_groups.insert(group.to_string());
        }
        let max = self.visible_rows().len().saturating_sub(1);
        self.cursor = self.cursor.min(max);
        cx.notify();
    }

    pub(super) fn move_cursor(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.visible_rows().len();
        if len == 0 {
            self.cursor = 0;
            return;
        }
        let max = (len - 1) as isize;
        self.cursor = (self.cursor as isize + delta).clamp(0, max) as usize;
        cx.notify();
    }

    pub(super) fn activate_cursor(&mut self, new_tab: bool, cx: &mut Context<Self>) {
        let rows = self.visible_rows();
        match rows.get(self.cursor) {
            Some(SidebarRow::Group { name, .. }) => {
                let name = name.clone();
                self.toggle_group(&name, cx);
            }
            Some(SidebarRow::Entry(ix)) => {
                if let Some(entry) = self.entries.get(*ix) {
                    let query = entry.query.clone();
                    self.finish_temporary_expand();
                    cx.emit(SidebarEvent::OpenSearch { query, new_tab });
                    cx.notify();
                }
            }
            None => {}
        }
    }

    pub(super) fn focused_entry(&self) -> Option<SavedSearch> {
        let rows = self.visible_rows();
        match rows.get(self.cursor) {
            Some(SidebarRow::Entry(ix)) => self.entries.get(*ix).cloned(),
            _ => None,
        }
    }
}
