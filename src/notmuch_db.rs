//! Notmuch database queries (background streaming) and atomic tag mutations.
//!
//! Each read query opens its own read-only handle on a worker thread (cheap in
//! libnotmuch). Writes open a short-lived read-write handle (`open_rw`), apply
//! changes inside one atomic section with optional `maildir.synchronize_flags`,
//! and close immediately so `notmuch new` or other clients aren't locked out.

use anyhow::{Context, Result, anyhow};
use notmuch::{ConfigKey, Database, DatabaseMode, Exclude, Message, Query, Sort};
use std::collections::{BTreeSet, HashMap};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::{self, UnboundedReceiver};

/// Small initial batch so the first screen paints in tens of milliseconds,
/// followed by larger batches for high throughput on big queries.
const FIRST_BATCH: usize = 100;
const BATCH: usize = 2000;
const CANCEL_CHECK_EVERY: usize = 64;

/// More changed threads than this and the list falls back to a full refresh.
const MAX_CHANGED_THREADS: usize = 1000;

/// Snapshot of the notmuch Xapian database revision counter.
/// Revisions are only comparable within the same database `uuid`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbRevision {
    pub uuid: String,
    pub revision: u64,
}

fn revision_of(db: &Database) -> DbRevision {
    let r = db.revision();
    #[allow(clippy::unnecessary_cast)]
    DbRevision {
        uuid: r.uuid,
        revision: r.revision as u64,
    }
}

/// Cheaply read the current notmuch database revision (changes on every
/// `notmuch new`, tag mutation, or external mail client write).
pub fn db_revision() -> Result<DbRevision> {
    let db = open_ro()?;
    Ok(revision_of(&db))
}

#[derive(Clone, Debug)]
pub struct ThreadRow {
    pub id: String,
    pub newest_date: i64,
    pub authors: String,
    pub subject: String,
    pub matched: i32,
    pub total: i32,
    pub tags: Vec<String>,
    pub unread: bool,
}

#[derive(Debug)]
pub enum SearchEvent {
    Batch {
        generation: u64,
        threads: Vec<ThreadRow>,
    },
    Finished {
        generation: u64,
        count: usize,
        elapsed_ms: f64,
        revision: DbRevision,
    },
    Error {
        generation: u64,
        message: String,
    },
}

/// Incremental delta for a search query since a previous [`DbRevision`].
#[derive(Clone, Debug)]
pub struct SearchChanges {
    pub revision: DbRevision,
    /// Every thread modified since the prior revision (matching or not).
    pub changed: Vec<String>,
    /// Subset of `changed` that currently matches the query, newest first.
    pub matching: Vec<ThreadRow>,
}

/// The notmuch bindings panic on a NUL byte in a string they pass to the
/// library (`CString::new(..).unwrap()`): a query or tag with one is an error
/// here instead. Such text can come from a paste or the config.
fn no_nul(what: &str, text: &str) -> Result<()> {
    if text.contains('\0') {
        return Err(anyhow!("{what} contains a NUL character: {text:?}"));
    }
    Ok(())
}

/// `Database::create_query` without its panic on a NUL byte.
trait QueryExt {
    fn query(&self, query: &str) -> Result<Query>;
}

impl QueryExt for Database {
    fn query(&self, query: &str) -> Result<Query> {
        no_nul("the query", query)?;
        Ok(self.create_query(query)?)
    }
}

/// Tags the bindings can take (no NUL byte), or the error.
pub fn check_tags<'a>(tags: impl IntoIterator<Item = &'a String>) -> Result<()> {
    tags.into_iter().try_for_each(|t| no_nul("a tag", t))
}

/// The message's file. The bindings panic on a name that isn't UTF-8
/// (`to_str().unwrap()`): then `None`, and the message can't be opened.
pub fn message_path(msg: &Message) -> Option<PathBuf> {
    catch_unwind(AssertUnwindSafe(|| msg.filename().to_path_buf())).ok()
}

/// All of the message's files; `None` as for `message_path`.
pub fn message_paths(msg: &Message) -> Option<Vec<PathBuf>> {
    catch_unwind(AssertUnwindSafe(|| msg.filenames().collect())).ok()
}

pub fn open_ro() -> Result<Database> {
    Database::open_with_config(None::<&str>, DatabaseMode::ReadOnly, None::<&str>, None)
        .map_err(|e| anyhow!("failed to open notmuch database: {e}"))
}

/// Open the notmuch database read-write, retrying transient Xapian lock errors
/// (e.g. while `notmuch new` is running) while failing immediately on permanent
/// errors.
pub fn open_rw() -> Result<Database> {
    const ATTEMPTS: u32 = 20;
    let mut last_err = String::new();
    for attempt in 0..ATTEMPTS {
        match Database::open_with_config(None::<&str>, DatabaseMode::ReadWrite, None::<&str>, None)
        {
            Ok(db) => return Ok(db),
            Err(e) if !may_be_locked(&e) => {
                return Err(anyhow!("failed to open notmuch database for writing: {e}"));
            }
            Err(e) => {
                last_err = e.to_string();
                if attempt + 1 < ATTEMPTS {
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
    }
    Err(anyhow!(
        "failed to open notmuch database for writing (locked?): {last_err}"
    ))
}

fn may_be_locked(e: &notmuch::Error) -> bool {
    use notmuch::{Error, Status};
    matches!(
        e,
        Error::NotmuchError(Status::XapianException)
            | Error::NotmuchVerboseError(Status::XapianException, _)
    ) || e.to_string().to_ascii_lowercase().contains("lock")
}

/// Apply `search.exclude_tags` from the user's notmuch config (notmuch itself
/// ignores an exclude when the query explicitly mentions that tag).
fn apply_excludes(db: &Database, q: &Query) {
    for tag in db
        .config_values(ConfigKey::ExcludeTags)
        .into_iter()
        .flatten()
    {
        let _ = q.add_tag_exclude(&tag);
    }
    q.set_omit_excluded(Exclude::True);
}

fn thread_row(t: &notmuch::Thread) -> ThreadRow {
    let tags: Vec<String> = t.tags().collect();
    let unread = tags.iter().any(|tag| tag == "unread");
    let subject = t.subject().into_owned();
    let newest_date = t.newest_date();
    ThreadRow {
        id: t.id().to_owned(),
        newest_date,
        authors: t.authors().join(", "),
        subject: if subject.trim().is_empty() {
            "(No subject)".to_string()
        } else {
            subject
        },
        matched: t.matched_messages(),
        total: t.total_messages(),
        tags,
        unread,
    }
}

/// Find threads modified since `since` and which of them currently match
/// `query`, enabling flicker-free in-place list updates without re-running the
/// entire search. Returns `Ok(None)` if the database UUID changed or more than
/// `MAX_CHANGED_THREADS` changed (caller should fall back to a full refresh).
pub fn changes_since(query: &str, since: &DbRevision) -> Result<Option<SearchChanges>> {
    let db = open_ro()?;
    // Capture revision BEFORE querying so concurrent writes are caught next poll.
    let revision = revision_of(&db);
    if revision.uuid != since.uuid {
        return Ok(None);
    }
    if revision.revision <= since.revision {
        return Ok(Some(SearchChanges {
            revision,
            changed: Vec::new(),
            matching: Vec::new(),
        }));
    }

    // Intentionally omit excludes so threads newly tagged spam/deleted show up
    // in `changed` and get dimmed out of the list.
    let q_mod = db
        .query(&format!("lastmod:{}..", since.revision + 1))
        .map_err(|e| anyhow!("lastmod query failed: {e}"))?;
    let mut changed = Vec::new();
    for t in q_mod
        .search_threads()
        .map_err(|e| anyhow!("lastmod search failed: {e}"))?
    {
        if changed.len() >= MAX_CHANGED_THREADS {
            return Ok(None);
        }
        changed.push(t.id().to_owned());
    }

    let mut matching = Vec::new();
    if !changed.is_empty() {
        let ids = changed
            .iter()
            .map(|id| format!("thread:{id}"))
            .collect::<Vec<_>>()
            .join(" or ");
        let combined = match query.trim() {
            "" | "*" => ids,
            q => format!("({q}) and ({ids})"),
        };
        let q = db
            .query(&combined)
            .map_err(|e| anyhow!("delta search query failed: {e}"))?;
        q.set_sort(Sort::NewestFirst);
        apply_excludes(&db, &q);
        matching = q
            .search_threads()
            .map_err(|e| anyhow!("delta search failed: {e}"))?
            .map(|t| thread_row(&t))
            .collect();
    }

    Ok(Some(SearchChanges {
        revision,
        changed,
        matching,
    }))
}

/// Start a streaming notmuch thread search on a background OS thread.
///
/// The worker stops early if `active_generation` advances past `generation` or
/// if the receiver is dropped.
pub fn spawn_search(
    query: String,
    generation: u64,
    active_generation: Arc<AtomicU64>,
) -> UnboundedReceiver<SearchEvent> {
    let (tx, rx) = mpsc::unbounded_channel();

    std::thread::spawn(move || {
        let is_stale = || active_generation.load(Ordering::Acquire) != generation;
        if let Err(err) = run_search(&query, generation, &is_stale, &tx) {
            if !is_stale() {
                let _ = tx.send(SearchEvent::Error {
                    generation,
                    message: format!("{err:#}"),
                });
            }
        }
    });

    rx
}

fn run_search(
    query: &str,
    generation: u64,
    is_stale: &dyn Fn() -> bool,
    tx: &mpsc::UnboundedSender<SearchEvent>,
) -> Result<()> {
    let start = Instant::now();
    let db = open_ro()?;
    let revision = revision_of(&db);

    let q_str = if query.trim().is_empty() { "*" } else { query };
    let q = db
        .query(q_str)
        .map_err(|e| anyhow!("invalid query `{q_str}`: {e}"))?;
    q.set_sort(Sort::NewestFirst);
    apply_excludes(&db, &q);

    let mut batch = Vec::with_capacity(FIRST_BATCH);
    let mut batch_limit = FIRST_BATCH;
    let mut count = 0usize;

    let threads = q
        .search_threads()
        .map_err(|e| anyhow!("search failed: {e}"))?;

    for thread in threads {
        batch.push(thread_row(&thread));
        count += 1;

        if count % CANCEL_CHECK_EVERY == 0 && is_stale() {
            return Ok(());
        }

        if batch.len() >= batch_limit {
            let chunk = std::mem::replace(&mut batch, Vec::with_capacity(BATCH));
            if tx
                .send(SearchEvent::Batch {
                    generation,
                    threads: chunk,
                })
                .is_err()
            {
                return Ok(());
            }
            batch_limit = BATCH;
        }
    }

    if is_stale() {
        return Ok(());
    }

    if !batch.is_empty() {
        let _ = tx.send(SearchEvent::Batch {
            generation,
            threads: batch,
        });
    }

    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    let _ = tx.send(SearchEvent::Finished {
        generation,
        count,
        elapsed_ms,
        revision,
    });

    Ok(())
}

/// Metadata for a single message inside a notmuch thread (loaded from the DB
/// without reading the Maildir file off disk until the message is expanded).
#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct ThreadMessageMeta {
    pub id: String,
    pub path: PathBuf,
    pub depth: usize,
    pub from: String,
    pub to: String,
    pub cc: String,
    /// Unix seconds (formatted at render time by `dates::format_compact`).
    pub date: i64,
    pub subject: String,
    pub tags: Vec<String>,
    pub unread: bool,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct ThreadDetail {
    pub thread_id: String,
    pub subject: String,
    pub messages: Vec<ThreadMessageMeta>,
    pub revision: DbRevision,
}

/// Load all messages belonging to `thread_id` in reply-tree order (with nesting
/// depth), without opening the underlying Maildir files yet.
pub fn load_thread_messages(thread_id: &str) -> Result<ThreadDetail> {
    let db = open_ro()?;
    let revision = revision_of(&db);
    load_thread_messages_in_db(&db, thread_id, revision)
}

/// Reload `thread_id` only if at least one message in it changed since `since`
/// (or if the database UUID changed). Returns `Ok(None)` when untouched.
pub fn load_thread_messages_if_changed(
    thread_id: &str,
    since: &DbRevision,
) -> Result<Option<ThreadDetail>> {
    let db = open_ro()?;
    let revision = revision_of(&db);
    if revision.uuid == since.uuid {
        if revision.revision <= since.revision {
            return Ok(None);
        }
        let q = db
            .query(&format!(
                "thread:{thread_id} and lastmod:{}..",
                since.revision + 1
            ))
            .map_err(|e| anyhow!("failed to check thread {thread_id} changes: {e}"))?;
        if q.search_messages()
            .map_err(|e| anyhow!("failed to search thread {thread_id} changes: {e}"))?
            .next()
            .is_none()
        {
            return Ok(None);
        }
    }
    load_thread_messages_in_db(&db, thread_id, revision).map(Some)
}

fn load_thread_messages_in_db(
    db: &Database,
    thread_id: &str,
    revision: DbRevision,
) -> Result<ThreadDetail> {
    let q = db
        .query(&format!("thread:{thread_id}"))
        .map_err(|e| anyhow!("failed to query thread {thread_id}: {e}"))?;
    q.set_sort(Sort::OldestFirst);

    let thread = q
        .search_threads()
        .map_err(|e| anyhow!("failed to search thread {thread_id}: {e}"))?
        .next()
        .with_context(|| format!("thread {thread_id} not found"))?;

    let subject_raw = thread.subject().into_owned();
    let subject = if subject_raw.trim().is_empty() {
        "(No subject)".to_string()
    } else {
        subject_raw
    };

    let mut messages = Vec::new();
    for msg in thread.toplevel_messages() {
        collect_message_tree(&msg, 0, &mut messages);
    }

    if messages.is_empty() {
        anyhow::bail!("no messages found in thread {thread_id}");
    }

    Ok(ThreadDetail {
        thread_id: thread_id.to_string(),
        subject,
        messages,
        revision,
    })
}

/// Build a notmuch `"from:\"<addr>\""` query from a `From:` header value
/// (extracting the angle-bracketed address when present, matching `notmuch-tauri`).
pub fn from_sender_query(from: &str) -> Option<String> {
    let extracted = match (from.find('<'), from.rfind('>')) {
        (Some(start), Some(end)) if end > start + 1 => &from[start + 1..end],
        _ => from,
    };
    let clean: String = extracted.trim().chars().filter(|&c| c != '"').collect();
    if clean.is_empty() {
        None
    } else {
        Some(format!("from:\"{clean}\""))
    }
}

/// Look up the `from:"..."` query for the first message of `thread_id`.
pub fn first_sender_query(thread_id: &str) -> Result<Option<String>> {
    let db = open_ro()?;
    let q = db
        .query(&format!("thread:{thread_id}"))
        .map_err(|e| anyhow!("failed to query thread {thread_id}: {e}"))?;
    q.set_sort(Sort::OldestFirst);
    let Some(msg) = q
        .search_messages()
        .map_err(|e| anyhow!("failed to search thread {thread_id}: {e}"))?
        .next()
    else {
        return Ok(None);
    };
    let from = msg.header("From").ok().flatten().unwrap_or_default();
    Ok(from_sender_query(&from))
}

fn collect_message_tree(
    msg: &notmuch::Message,
    depth: usize,
    out: &mut Vec<ThreadMessageMeta>,
) {
    let tags: Vec<String> = msg.tags().collect();
    let unread = tags.iter().any(|t| t == "unread");
    let header = |name: &str| {
        msg.header(name)
            .ok()
            .flatten()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let from = header("From").unwrap_or_else(|| "(Unknown sender)".to_string());
    let to = header("To").unwrap_or_default();
    let cc = header("Cc").unwrap_or_default();
    let subject = header("Subject").unwrap_or_else(|| "(No subject)".to_string());

    out.push(ThreadMessageMeta {
        id: msg.id().into_owned(),
        // Empty for a file name the bindings can't give: reading it fails
        // and the card says so.
        path: message_path(msg).unwrap_or_default(),
        depth,
        from,
        to,
        cc,
        date: msg.date(),
        subject,
        tags,
        unread,
    });

    for reply in msg.replies() {
        collect_message_tree(&reply, depth + 1, out);
    }
}

/// Updated tags for a single message after a mutation.
#[derive(Clone, Debug)]
pub struct MessageTags {
    pub id: String,
    pub tags: Vec<String>,
}

/// Effective tag diff applied to one message — used to build exact, safe undo
/// operations that never clobber unrelated tags modified later.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TagChange {
    pub id: String,
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

/// Authoritative tag state read back after a mutation, for live UI updates in
/// both the thread list and any open thread view.
#[derive(Clone, Debug)]
pub struct TagUpdate {
    pub thread_id: String,
    pub thread_tags: Vec<String>,
    pub messages: Vec<MessageTags>,
    pub changes: Vec<TagChange>,
    /// For each active search query checked after the commit: `Some(matched)`
    /// if the thread still matches the query, or `None` if it dropped out.
    pub query_matches: HashMap<String, Option<i32>>,
}

struct TagOp<'a> {
    msg: Message,
    add: &'a [String],
    remove: &'a [String],
}

/// Parse user-entered tag operations (`+todo -inbox flagged`) into deduplicated
/// `(add, remove)` lists. Bare words without `+`/`-` are treated as additions.
pub fn parse_tag_ops(input: &str) -> (Vec<String>, Vec<String>) {
    let mut add = BTreeSet::new();
    let mut remove = BTreeSet::new();
    for raw in input.split_whitespace() {
        if let Some(tag) = raw.strip_prefix('-') {
            if !tag.is_empty() {
                add.remove(tag);
                remove.insert(tag.to_string());
            }
        } else {
            let tag = raw.strip_prefix('+').unwrap_or(raw);
            if !tag.is_empty() {
                remove.remove(tag);
                add.insert(tag.to_string());
            }
        }
    }
    (add.into_iter().collect(), remove.into_iter().collect())
}

/// Result of a multi-thread batch mutation or batch undo, containing per-thread
/// live UI updates plus the combined list of message-level `TagChange`s for undo.
#[derive(Clone, Debug)]
pub struct BatchTagUpdate {
    pub updates: Vec<TagUpdate>,
    pub changes: Vec<TagChange>,
}

/// Add and/or remove tags on every message of `thread_id`, and check whether
/// the thread still matches each query in `queries`.
pub fn tag_thread(
    thread_id: &str,
    add: &[String],
    remove: &[String],
    queries: &[String],
) -> Result<TagUpdate> {
    let db = open_rw()?;
    let q = db
        .query(&format!("thread:{thread_id}"))
        .map_err(|e| anyhow!("invalid thread query {thread_id}: {e}"))?;
    let msgs: Vec<Message> = q
        .search_messages()
        .map_err(|e| anyhow!("failed to search thread {thread_id}: {e}"))?
        .collect();
    let ops: Vec<TagOp<'_>> = msgs
        .into_iter()
        .map(|msg| TagOp { msg, add, remove })
        .collect();
    let changes = apply_tag_ops(&db, &ops)?;
    read_back_thread_tags(&db, thread_id, changes, queries)
}

/// Add and/or remove tags across multiple threads in a single atomic notmuch
/// transaction, returning updated tags & query matches for every thread.
pub fn tag_threads(
    thread_ids: &[String],
    add: &[String],
    remove: &[String],
    queries: &[String],
) -> Result<BatchTagUpdate> {
    let db = open_rw()?;
    let mut ops: Vec<TagOp<'_>> = Vec::new();
    for tid in thread_ids {
        let q = db
            .query(&format!("thread:{tid}"))
            .map_err(|e| anyhow!("invalid thread query {tid}: {e}"))?;
        for msg in q
            .search_messages()
            .map_err(|e| anyhow!("failed to search thread {tid}: {e}"))?
        {
            ops.push(TagOp { msg, add, remove });
        }
    }
    let changes = apply_tag_ops(&db, &ops)?;
    let mut updates = Vec::with_capacity(thread_ids.len());
    for tid in thread_ids {
        updates.push(read_back_thread_tags(&db, tid, Vec::new(), queries)?);
    }
    Ok(BatchTagUpdate { updates, changes })
}

/// Add and/or remove tags on one or more messages inside `thread_id` in a
/// single atomic notmuch transaction, and re-check `queries`.
pub fn tag_messages(
    thread_id: &str,
    message_ids: &[String],
    add: &[String],
    remove: &[String],
    queries: &[String],
) -> Result<TagUpdate> {
    let db = open_rw()?;
    let mut ops = Vec::with_capacity(message_ids.len());
    for message_id in message_ids {
        let msg = db
            .find_message(message_id)
            .map_err(|e| anyhow!("failed to find message {message_id}: {e}"))?
            .with_context(|| format!("message not found: {message_id}"))?;
        ops.push(TagOp { msg, add, remove });
    }
    let changes = apply_tag_ops(&db, &ops)?;
    read_back_thread_tags(&db, thread_id, changes, queries)
}

/// Revert an earlier set of `TagChange`s across one or more threads inside a
/// single atomic section, and re-check `queries` for every affected thread.
pub fn undo_batch(
    thread_ids: &[String],
    changes: &[TagChange],
    queries: &[String],
) -> Result<BatchTagUpdate> {
    let db = open_rw()?;
    let mut ops = Vec::with_capacity(changes.len());
    for change in changes {
        let msg = db
            .find_message(&change.id)
            .map_err(|e| anyhow!("failed to find message {}: {e}", change.id))?
            .with_context(|| format!("message not found: {}", change.id))?;
        ops.push(TagOp {
            msg,
            add: &change.removed,
            remove: &change.added,
        });
    }
    let undone = apply_tag_ops(&db, &ops)?;
    let mut updates = Vec::with_capacity(thread_ids.len());
    for tid in thread_ids {
        updates.push(read_back_thread_tags(&db, tid, Vec::new(), queries)?);
    }
    Ok(BatchTagUpdate {
        updates,
        changes: undone,
    })
}

/// Return every tag in the notmuch database, sorted (for tag prompt suggestions).
pub fn all_tags() -> Result<Vec<String>> {
    let db = open_ro()?;
    let mut tags: Vec<String> = db
        .all_tags()
        .map_err(|e| anyhow!("failed to list tags: {e}"))?
        .collect();
    tags.sort();
    Ok(tags)
}

/// Build `<query> and tag:unread`, handling `*` / empty queries cleanly since
/// notmuch treats `*` as match-all only on its own.
fn unread_query_for(query: &str) -> String {
    match query.trim() {
        "" | "*" => "tag:unread".to_string(),
        q => format!("({q}) and tag:unread"),
    }
}

/// Count unread threads matching each query in `queries` using a single
/// read-only notmuch handle (for saved-searches sidebar badges).
pub fn count_unread_for_queries(queries: &[String]) -> Vec<Option<u32>> {
    let Ok(db) = open_ro() else {
        return vec![None; queries.len()];
    };
    queries
        .iter()
        .map(|query| {
            let uq = unread_query_for(query);
            let q = db.query(&uq).ok()?;
            apply_excludes(&db, &q);
            q.count_threads().ok()
        })
        .collect()
}

fn apply_tag_ops(db: &Database, ops: &[TagOp<'_>]) -> Result<Vec<TagChange>> {
    for TagOp { add, remove, .. } in ops {
        check_tags(add.iter().chain(remove.iter()))?;
    }
    let sync_flags = db.config_bool(ConfigKey::MaildirFlags).unwrap_or(false);
    db.begin_atomic()
        .map_err(|e| anyhow!("failed to begin notmuch atomic section: {e}"))?;

    let result = (|| -> std::result::Result<Vec<TagChange>, notmuch::Error> {
        let mut changes = Vec::new();
        for TagOp { msg, add, remove } in ops {
            let before: BTreeSet<String> = msg.tags().collect();
            if add.iter().all(|t| before.contains(t))
                && !remove.iter().any(|t| before.contains(t))
            {
                continue;
            }
            msg.freeze()?;
            for tag in remove.iter() {
                msg.remove_tag(tag)?;
            }
            for tag in add.iter() {
                msg.add_tag(tag)?;
            }
            msg.thaw()?;
            if sync_flags {
                msg.tags_to_maildir_flags()?;
            }
            let after: BTreeSet<String> = msg.tags().collect();
            let added: Vec<String> = after.difference(&before).cloned().collect();
            let removed: Vec<String> = before.difference(&after).cloned().collect();
            if !added.is_empty() || !removed.is_empty() {
                changes.push(TagChange {
                    id: msg.id().into_owned(),
                    added,
                    removed,
                });
            }
        }
        Ok(changes)
    })();

    // On error, deliberately skip `end_atomic` so dropping `db` rolls back the
    // partial atomic section cleanly.
    let changes = result.map_err(|e| anyhow!("failed to update tags: {e}"))?;
    db.end_atomic()
        .map_err(|e| anyhow!("failed to commit notmuch atomic section: {e}"))?;
    Ok(changes)
}

fn combine_thread_query(thread_id: &str, query: &str) -> String {
    // `*` is match-all only on its own in notmuch; `(*) and (thread:...)` can
    // miss rows. Using `thread:{id}` directly still applies `search.exclude_tags`
    // (so tagging a thread `+deleted` or `+spam` drops it from `*` unless the
    // query explicitly mentions that tag).
    match query.trim() {
        "" | "*" => format!("thread:{thread_id}"),
        q => format!("({q}) and (thread:{thread_id})"),
    }
}

fn check_thread_matches_query(db: &Database, thread_id: &str, query: &str) -> Result<Option<i32>> {
    let combined = combine_thread_query(thread_id, query);
    let q = db
        .query(&combined)
        .map_err(|e| anyhow!("invalid query `{combined}`: {e}"))?;
    apply_excludes(db, &q);
    Ok(q.search_threads()
        .map_err(|e| anyhow!("match check failed: {e}"))?
        .next()
        .map(|t| t.matched_messages()))
}

fn read_back_thread_tags(
    db: &Database,
    thread_id: &str,
    changes: Vec<TagChange>,
    queries: &[String],
) -> Result<TagUpdate> {
    let q = db
        .query(&format!("thread:{thread_id}"))
        .map_err(|e| anyhow!("failed to read back thread {thread_id}: {e}"))?;
    let messages: Vec<MessageTags> = q
        .search_messages()
        .map_err(|e| anyhow!("failed to read back messages for {thread_id}: {e}"))?
        .map(|m| MessageTags {
            id: m.id().into_owned(),
            tags: m.tags().collect(),
        })
        .collect();
    let thread_tags: Vec<String> = messages
        .iter()
        .flat_map(|m| m.tags.iter().cloned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let mut query_matches = HashMap::new();
    for query in queries {
        if query_matches.contains_key(query) {
            continue;
        }
        if let Ok(matched) = check_thread_matches_query(db, thread_id, query) {
            query_matches.insert(query.clone(), matched);
        }
    }

    Ok(TagUpdate {
        thread_id: thread_id.to_string(),
        thread_tags,
        messages,
        changes,
        query_matches,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nul_bytes_are_errors_not_panics() {
        assert!(check_tags(&["inbox".to_string(), "ärger".to_string()]).is_ok());
        let err = check_tags(&["in\0box".to_string()]).unwrap_err().to_string();
        assert!(err.contains("NUL"), "{err}");
        assert!(no_nul("the query", "tag:inbox and from:ä").is_ok());
        assert!(no_nul("the query", "tag:in\0box").is_err());
    }

    #[test]
    fn parses_tag_ops_with_prefixes_and_overrides() {
        let (add, remove) = parse_tag_ops("+todo -inbox flagged - + +todo -flagged");
        assert_eq!(add, vec!["todo".to_string()]);
        assert_eq!(remove, vec!["flagged".to_string(), "inbox".to_string()]);
    }

    #[test]
    fn combines_thread_query_for_match_checks() {
        assert_eq!(combine_thread_query("abc", ""), "thread:abc");
        assert_eq!(combine_thread_query("abc", "  * "), "thread:abc");
        assert_eq!(
            combine_thread_query("abc", "tag:inbox"),
            "(tag:inbox) and (thread:abc)"
        );
        assert_eq!(
            combine_thread_query("abc", "tag:inbox or tag:todo"),
            "(tag:inbox or tag:todo) and (thread:abc)"
        );
    }

    #[test]
    fn builds_sender_query_from_header() {
        assert_eq!(
            from_sender_query(r#""Jane Doe (@jdoe)" <gitlab@git.example.com>"#).as_deref(),
            Some(r#"from:"gitlab@git.example.com""#)
        );
        assert_eq!(
            from_sender_query("alerts@example.com").as_deref(),
            Some(r#"from:"alerts@example.com""#)
        );
        assert_eq!(from_sender_query("   "), None);
    }
}
