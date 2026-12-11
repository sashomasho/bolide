//! Read-only notmuch database queries with background streaming.
//!
//! Each query opens its own read-only handle on a worker thread (cheap in
//! libnotmuch, and avoids locking out `notmuch new` or other clients).

use anyhow::{Context, Result, anyhow};
use jiff::{Timestamp, Zoned, tz::TimeZone};
use notmuch::{ConfigKey, Database, DatabaseMode, Exclude, Query, Sort};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::Instant;
use tokio::sync::mpsc::{self, UnboundedReceiver};

/// Small initial batch so the first screen paints in tens of milliseconds,
/// followed by larger batches for high throughput on big queries.
const FIRST_BATCH: usize = 100;
const BATCH: usize = 2000;
const CANCEL_CHECK_EVERY: usize = 64;

#[derive(Clone, Debug)]
pub struct ThreadRow {
    pub id: String,
    pub date_label: String,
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
    },
    Error {
        generation: u64,
        message: String,
    },
}

pub fn open_ro() -> Result<Database> {
    Database::open_with_config(None::<&str>, DatabaseMode::ReadOnly, None::<&str>, None)
        .map_err(|e| anyhow!("failed to open notmuch database: {e}"))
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

fn format_thread_date(unix_secs: i64, now: &Zoned, tz: &TimeZone) -> String {
    let Ok(ts) = Timestamp::from_second(unix_secs) else {
        return String::new();
    };
    let zdt = ts.to_zoned(tz.clone());
    if zdt.date() == now.date() {
        zdt.strftime("%H:%M").to_string()
    } else if zdt.year() == now.year() {
        zdt.strftime("%b %e").to_string()
    } else {
        zdt.strftime("%Y-%m-%d").to_string()
    }
}

fn thread_row(t: &notmuch::Thread, now: &Zoned, tz: &TimeZone) -> ThreadRow {
    let tags: Vec<String> = t.tags().collect();
    let unread = tags.iter().any(|tag| tag == "unread");
    let subject = t.subject().into_owned();
    ThreadRow {
        id: t.id().to_owned(),
        date_label: format_thread_date(t.newest_date(), now, tz),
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

    let q_str = if query.trim().is_empty() { "*" } else { query };
    let q = db
        .create_query(q_str)
        .map_err(|e| anyhow!("invalid query `{q_str}`: {e}"))?;
    q.set_sort(Sort::NewestFirst);
    apply_excludes(&db, &q);

    let tz = TimeZone::system();
    let now = Zoned::now();

    let mut batch = Vec::with_capacity(FIRST_BATCH);
    let mut batch_limit = FIRST_BATCH;
    let mut count = 0usize;

    let threads = q
        .search_threads()
        .map_err(|e| anyhow!("search failed: {e}"))?;

    for thread in threads {
        batch.push(thread_row(&thread, &now, &tz));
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
    pub date_label: String,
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
}

/// Load all messages belonging to `thread_id` in reply-tree order (with nesting
/// depth), without opening the underlying Maildir files yet.
pub fn load_thread_messages(thread_id: &str) -> Result<ThreadDetail> {
    let db = open_ro()?;
    let q = db
        .create_query(&format!("thread:{thread_id}"))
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

    let tz = TimeZone::system();
    let now = Zoned::now();
    let mut messages = Vec::new();
    for msg in thread.toplevel_messages() {
        collect_message_tree(&msg, 0, &now, &tz, &mut messages);
    }

    if messages.is_empty() {
        anyhow::bail!("no messages found in thread {thread_id}");
    }

    Ok(ThreadDetail {
        thread_id: thread_id.to_string(),
        subject,
        messages,
    })
}

fn collect_message_tree(
    msg: &notmuch::Message,
    depth: usize,
    now: &Zoned,
    tz: &TimeZone,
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
    let subject = header("Subject").unwrap_or_else(|| "(No subject)".to_string());

    out.push(ThreadMessageMeta {
        id: msg.id().into_owned(),
        path: msg.filename().to_path_buf(),
        depth,
        from,
        to,
        date_label: format_thread_date(msg.date(), now, tz),
        subject,
        tags,
        unread,
    });

    for reply in msg.replies() {
        collect_message_tree(&reply, depth + 1, now, tz, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_dates_relative_to_now() {
        let tz = TimeZone::UTC;
        let now = Timestamp::from_second(1_765_447_200) // 2025-12-11 10:00:00 UTC
            .unwrap()
            .to_zoned(tz.clone());

        // Same day -> HH:MM
        assert_eq!(format_thread_date(1_765_443_600, &now, &tz), "09:00");
        // Earlier same year -> Mon DD
        assert_eq!(format_thread_date(1_762_000_000, &now, &tz), "Nov  1");
        // Previous year -> YYYY-MM-DD
        assert_eq!(format_thread_date(1_700_000_000, &now, &tz), "2023-11-14");
    }
}
