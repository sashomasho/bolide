//! Reordering saved searches: moving an entry or a whole group, keeping groups together.

use crate::config::SavedSearch;
use std::collections::HashSet;

use super::*;

#[derive(Clone, Debug)]
pub(super) enum MoveTarget<'a> {
    Entry(&'a str),
    Group(&'a str),
}

/// Split `entries` (already grouped by `order_entries_by_group`) into top-level
/// contiguous blocks: each ungrouped entry is a 1-element block, and each
/// group is a block of all its members.
fn top_level_blocks(entries: &[SavedSearch]) -> Vec<(Option<&str>, std::ops::Range<usize>)> {
    let mut blocks = Vec::new();
    let mut i = 0;
    while i < entries.len() {
        let g = entries[i]
            .group
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(group) = g {
            let start = i;
            while i < entries.len() && entries[i].group.as_deref().map(str::trim) == Some(group) {
                i += 1;
            }
            blocks.push((Some(group), start..i));
        } else {
            blocks.push((None, i..i + 1));
            i += 1;
        }
    }
    blocks
}

/// Compute the new ordered list of search names after moving an entry or group
/// by `delta` (`-1` = up, `+1` = down). Returns `None` if already at the boundary.
pub(super) fn compute_reordered_names(
    entries: &[SavedSearch],
    target: MoveTarget<'_>,
    delta: isize,
) -> Option<Vec<String>> {
    if delta == 0 {
        return None;
    }
    let mut reordered = entries.to_vec();
    match target {
        MoveTarget::Entry(name) => {
            let ix = reordered.iter().position(|e| e.name == name)?;
            let group = reordered[ix]
                .group
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if let Some(g) = group {
                // Move within the same group.
                let next = (ix as isize + delta) as usize;
                if (ix == 0 && delta < 0) || next >= reordered.len() {
                    return None;
                }
                if reordered[next].group.as_deref().map(str::trim) != Some(g.as_str()) {
                    return None;
                }
                reordered.swap(ix, next);
            } else {
                // Move ungrouped entry across adjacent top-level block.
                let blocks = top_level_blocks(&reordered);
                let b_ix = blocks.iter().position(|(_, r)| r.start == ix)?;
                let next_b = (b_ix as isize + delta) as usize;
                if (b_ix == 0 && delta < 0) || next_b >= blocks.len() {
                    return None;
                }
                let mut new_list = Vec::with_capacity(reordered.len());
                let mut block_ranges: Vec<std::ops::Range<usize>> =
                    blocks.into_iter().map(|(_, r)| r).collect();
                block_ranges.swap(b_ix, next_b);
                for range in block_ranges {
                    new_list.extend_from_slice(&reordered[range]);
                }
                reordered = new_list;
            }
        }
        MoveTarget::Group(group_name) => {
            let blocks = top_level_blocks(&reordered);
            let b_ix = blocks.iter().position(|(g, _)| *g == Some(group_name))?;
            let next_b = (b_ix as isize + delta) as usize;
            if (b_ix == 0 && delta < 0) || next_b >= blocks.len() {
                return None;
            }
            let mut new_list = Vec::with_capacity(reordered.len());
            let mut block_ranges: Vec<std::ops::Range<usize>> =
                blocks.into_iter().map(|(_, r)| r).collect();
            block_ranges.swap(b_ix, next_b);
            for range in block_ranges {
                new_list.extend_from_slice(&reordered[range]);
            }
            reordered = new_list;
        }
    }
    Some(reordered.into_iter().map(|e| e.name).collect())
}

/// Arrange saved searches in file order while clustering members of the same
/// `group` together at the position of the group's first entry.
pub(super) fn order_entries_by_group(list: Vec<SavedSearch>) -> Vec<SavedSearch> {
    let mut out = Vec::with_capacity(list.len());
    let mut placed_groups: HashSet<String> = HashSet::new();
    for entry in &list {
        match entry
            .group
            .as_deref()
            .map(str::trim)
            .filter(|g| !g.is_empty())
        {
            None => out.push(entry.clone()),
            Some(group) => {
                if placed_groups.insert(group.to_string()) {
                    for candidate in &list {
                        if candidate.group.as_deref().map(str::trim) == Some(group) {
                            out.push(candidate.clone());
                        }
                    }
                }
            }
        }
    }
    out
}

impl SidebarView {
    pub fn plan_move_entry(&self, name: &str, delta: isize) -> Option<Vec<String>> {
        compute_reordered_names(&self.entries, MoveTarget::Entry(name), delta)
    }

    pub fn plan_move_group(&self, group: &str, delta: isize) -> Option<Vec<String>> {
        compute_reordered_names(&self.entries, MoveTarget::Group(group), delta)
    }

    pub(super) fn move_cursor_item(&mut self, delta: isize, cx: &mut Context<Self>) {
        let rows = self.visible_rows();
        match rows.get(self.cursor) {
            Some(SidebarRow::Entry(ix)) => {
                if let Some(entry) = self.entries.get(*ix) {
                    let name = entry.name.clone();
                    if let Some(names) =
                        compute_reordered_names(&self.entries, MoveTarget::Entry(&name), delta)
                    {
                        cx.emit(SidebarEvent::ReorderSearches(names));
                    }
                }
            }
            Some(SidebarRow::Group { name, .. }) => {
                let name = name.clone();
                if let Some(names) =
                    compute_reordered_names(&self.entries, MoveTarget::Group(&name), delta)
                {
                    cx.emit(SidebarEvent::ReorderSearches(names));
                }
            }
            None => {}
        }
    }
}
