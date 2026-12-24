//! Running the search and keeping its results up to date with the database.

use crate::mail::notmuch_db::{
    DbRevision, SearchChanges, SearchEvent, TagUpdate, ThreadRow, changes_since, spawn_search,
};
use crate::{mail::query_history, perf};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;

use super::*;

#[derive(Clone, Debug)]
pub(super) enum SearchStatus {
    /// `first_ms`: when the first batch arrived (for the perf stats).
    Searching {
        first_ms: Option<f32>,
    },
    Done {
        count: usize,
        elapsed_ms: f64,
        first_ms: Option<f32>,
        total_ms: f32,
    },
    Error(String),
}

impl ThreadListView {
    pub(super) fn submit_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.query_input.read(cx).value().to_string();
        let typed = query.clone();
        cx.background_executor()
            .spawn(async move { query_history::record(&typed) })
            .detach();
        window.focus(&self.focus_handle, cx);
        self.start_search(query, false, cx);
    }

    /// Re-run the active query, dropping dimmed stale rows while keeping the
    /// cursor on the same thread (if it still matches) and pruning marks.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let q = self.active_query.clone();
        self.start_search(q, true, cx);
    }

    pub(super) fn start_search(
        &mut self,
        query: String,
        preserve_selection: bool,
        cx: &mut Context<Self>,
    ) {
        let generation = self.search_generation.fetch_add(1, Ordering::AcqRel) + 1;
        let restore_id = if preserve_selection {
            self.threads.get(self.selected_index).map(|r| r.id.clone())
        } else {
            None
        };
        self.active_query = query.clone();
        cx.emit(ThreadListEvent::QueryChanged {
            query: query.clone(),
        });
        self.threads.clear();
        self.stale_threads.clear();
        if !preserve_selection {
            self.marked.clear();
            self.selected_index = 0;
            self.smooth.stop();
            self.scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
        }
        self.visual = None;
        self.seen_rev = None;
        self.syncing = false;
        self.pending_sync_rev = None;
        self.sync_task = None;
        self.status = SearchStatus::Searching { first_ms: None };
        let t0 = std::time::Instant::now();

        let mut rx = spawn_search(query, generation, self.search_generation.clone());

        // Dropping the previous Task cancels receiving from any earlier query.
        self.search_task = Some(cx.spawn(async move |this, cx| {
            while let Some(event) = rx.recv().await {
                let keep_going = this
                    .update(cx, |this, cx| {
                        let current = this.search_generation.load(Ordering::Acquire);
                        match event {
                            SearchEvent::Batch {
                                generation: g,
                                threads,
                            } if g == current => {
                                this.threads.extend(threads);
                                let first_ms = match this.status {
                                    SearchStatus::Searching {
                                        first_ms: Some(ms), ..
                                    } => ms,
                                    _ => perf::ms_since(t0),
                                };
                                this.status = SearchStatus::Searching {
                                    first_ms: Some(first_ms),
                                };
                                cx.notify();
                                true
                            }
                            SearchEvent::Finished {
                                generation: g,
                                count,
                                elapsed_ms,
                                revision,
                            } if g == current => {
                                let first_ms = match this.status {
                                    SearchStatus::Searching { first_ms, .. } => first_ms,
                                    _ => None,
                                };
                                this.status = SearchStatus::Done {
                                    count,
                                    elapsed_ms,
                                    first_ms,
                                    total_ms: perf::ms_since(t0),
                                };
                                this.seen_rev = Some(revision);
                                this.refresh_unread(cx);
                                if preserve_selection {
                                    if !this.marked.is_empty() {
                                        let present: HashSet<&str> =
                                            this.threads.iter().map(|r| r.id.as_str()).collect();
                                        this.marked.retain(|id| present.contains(id.as_str()));
                                    }
                                    if let Some(ref target_id) = restore_id
                                        && let Some(pos) =
                                            this.threads.iter().position(|r| &r.id == target_id)
                                    {
                                        this.selected_index = pos;
                                        this.scroll_handle
                                            .scroll_to_item(pos, ScrollStrategy::Nearest);
                                    }
                                }
                                if !this.threads.is_empty()
                                    && this.selected_index >= this.threads.len()
                                {
                                    this.selected_index = this.threads.len() - 1;
                                }
                                if let Some(pending) = this.pending_sync_rev.take() {
                                    this.on_db_revision(pending, cx);
                                }
                                cx.notify();
                                false
                            }
                            SearchEvent::Error {
                                generation: g,
                                message,
                            } if g == current => {
                                this.status = SearchStatus::Error(message);
                                cx.notify();
                                false
                            }
                            _ => false,
                        }
                    })
                    .unwrap_or(false);

                if !keep_going {
                    break;
                }
            }
        }));

        cx.notify();
    }

    /// Incrementally sync this list when the notmuch database revision advances
    /// (e.g. new mail arrived or another client updated tags).
    pub fn on_db_revision(&mut self, rev: DbRevision, cx: &mut Context<Self>) {
        let Some(since) = self.seen_rev.clone() else {
            // Initial search still streaming; remember so we sync right after.
            self.pending_sync_rev = Some(rev);
            return;
        };
        if since.uuid == rev.uuid && since.revision >= rev.revision {
            return;
        }
        if self.syncing {
            self.pending_sync_rev = Some(rev);
            return;
        }

        self.syncing = true;
        let query = self.active_query.clone();
        let gen_expected = self.search_generation.load(Ordering::Acquire);
        self.sync_task = Some(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { changes_since(&query, &since) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.syncing = false;
                if this.search_generation.load(Ordering::Acquire) != gen_expected {
                    return;
                }
                match res {
                    Ok(Some(changes)) => {
                        this.seen_rev = Some(changes.revision.clone());
                        if !changes.changed.is_empty() {
                            this.apply_changes(changes, cx);
                            this.refresh_unread(cx);
                        }
                    }
                    Ok(None) => {
                        // Database UUID changed or >1000 threads changed: full refresh.
                        this.refresh(cx);
                        return;
                    }
                    Err(_) => {
                        // Transient lock error (e.g. mid `notmuch new`); retry next poll.
                    }
                }
                if let Some(pending) = this.pending_sync_rev.take() {
                    this.on_db_revision(pending, cx);
                }
            });
        }));
    }

    fn apply_changes(&mut self, changes: SearchChanges, cx: &mut Context<Self>) {
        let sel_id = self.threads.get(self.selected_index).map(|r| r.id.clone());
        let mut index_by_id: HashMap<String, usize> = self
            .threads
            .iter()
            .enumerate()
            .map(|(ix, r)| (r.id.clone(), ix))
            .collect();
        let mut fresh: HashMap<String, ThreadRow> = changes
            .matching
            .into_iter()
            .map(|r| (r.id.clone(), r))
            .collect();

        let mut to_insert: Vec<ThreadRow> = Vec::new();
        for id in changes.changed {
            match fresh.remove(&id) {
                None => {
                    if index_by_id.contains_key(&id) {
                        self.stale_threads.insert(id);
                    }
                }
                Some(row) => {
                    self.stale_threads.remove(&id);
                    if let Some(&ix) = index_by_id.get(&id) {
                        let is_selected = sel_id.as_deref() == Some(id.as_str());
                        if self.threads[ix].newest_date == row.newest_date || is_selected {
                            self.threads[ix] = row;
                        } else {
                            to_insert.push(row);
                        }
                    } else {
                        to_insert.push(row);
                    }
                }
            }
        }

        if !to_insert.is_empty() {
            let moved: HashSet<String> = to_insert.iter().map(|r| r.id.clone()).collect();
            self.threads.retain(|r| !moved.contains(&r.id));
            // Insert newest-first by `newest_date`.
            for row in to_insert {
                let pos = self
                    .threads
                    .iter()
                    .position(|r| r.newest_date < row.newest_date)
                    .unwrap_or(self.threads.len());
                self.threads.insert(pos, row);
            }
            index_by_id = self
                .threads
                .iter()
                .enumerate()
                .map(|(ix, r)| (r.id.clone(), ix))
                .collect();
        }

        if let Some(ref target_id) = sel_id
            && let Some(&ix) = index_by_id.get(target_id)
        {
            self.selected_index = ix;
        }
        if !self.threads.is_empty() && self.selected_index >= self.threads.len() {
            self.selected_index = self.threads.len() - 1;
        }
        if let SearchStatus::Done { count, .. } = &mut self.status {
            *count = self.threads.len();
        }
        cx.notify();
    }

    /// Update a thread row's tags, unread status, matched count, and stale
    /// (no-longer-matching) state in place after a notmuch mutation.
    /// Count the shown query's unread threads in the background.
    fn refresh_unread(&mut self, cx: &mut Context<Self>) {
        let query = self.active_query.clone();
        // Replacing the task drops an older count still running.
        self.unread_task = Some(cx.spawn(async move |this, cx| {
            let count = cx
                .background_executor()
                .spawn(async move { crate::mail::notmuch_db::count_unread_for_queries(&[query]) })
                .await
                .into_iter()
                .next()
                .flatten();
            let _ = this.update(cx, |this, cx| {
                this.unread_count = count;
                cx.notify();
            });
        }));
    }

    pub fn apply_tag_update(&mut self, update: &TagUpdate, cx: &mut Context<Self>) {
        self.refresh_unread(cx);
        if let Some(row) = self.threads.iter_mut().find(|r| r.id == update.thread_id) {
            row.tags = update.thread_tags.clone();
            row.unread = row.tags.iter().any(|t| t == "unread");
            if let Some(matched_opt) = update.query_matches.get(&self.active_query) {
                match matched_opt {
                    Some(matched) => {
                        row.matched = *matched;
                        self.stale_threads.remove(&update.thread_id);
                    }
                    None => {
                        self.stale_threads.insert(update.thread_id.clone());
                    }
                }
            }
            cx.notify();
        }
    }
}
