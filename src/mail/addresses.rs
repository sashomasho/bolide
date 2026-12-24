//! Address completion for the composer.
//!
//! Builds an in-memory address list in the background from `notmuch address`:
//! people you wrote to (recipients of your own mail) rank far above people who
//! only wrote to you (senders). Rebuilt lazily when older than `MAX_AGE`.

use crate::mail::notmuch_db;
use lettre::message::Mailbox;
use notmuch::ConfigKey;
use serde::Deserialize;
use std::collections::HashMap;
use std::process::Command;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const MAX_AGE: Duration = Duration::from_secs(600);
/// After a failed build, wait this long before trying again.
const RETRY_AFTER: Duration = Duration::from_secs(60);
/// A recipient of your mail counts this many times a sender.
const WROTE_TO: u64 = 20;

#[derive(Debug, Clone)]
struct Entry {
    /// `Name <addr>` (or bare address).
    display: String,
    /// Lowercased name and address, for matching.
    hay: String,
    score: u64,
}

struct Index {
    entries: Arc<Vec<Entry>>,
    built: Option<Instant>,
    building: bool,
    failed: Option<Instant>,
}

static INDEX: LazyLock<Mutex<Index>> = LazyLock::new(|| {
    Mutex::new(Index {
        entries: Arc::new(Vec::new()),
        built: None,
        building: false,
        failed: None,
    })
});

/// The index, even after a panic elsewhere poisoned its lock: every update
/// leaves it whole (at worst stale), so completion keeps working.
fn index() -> MutexGuard<'static, Index> {
    INDEX.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Clears `building` when the build ends, also if it panics, so a later
/// call can try again.
struct Building;

impl Drop for Building {
    fn drop(&mut self) {
        index().building = false;
    }
}

/// Starts building (or rebuilding a stale) address index in the background.
pub fn warm_addresses() {
    let mut ix = index();
    if ix.building
        || ix.built.is_some_and(|t| t.elapsed() < MAX_AGE)
        || ix.failed.is_some_and(|t| t.elapsed() < RETRY_AFTER)
    {
        return;
    }
    ix.building = true;
    drop(ix);
    std::thread::spawn(|| {
        let _building = Building;
        let built = build();
        let mut ix = index();
        let error = match built {
            Ok(entries) => {
                ix.entries = Arc::new(entries);
                ix.built = Some(Instant::now());
                ix.failed = None;
                None
            }
            Err(e) => {
                ix.failed = Some(Instant::now());
                Some(e)
            }
        };
        drop(ix);
        // Not under the lock: printing can panic (stderr a closed pipe).
        if let Some(e) = error {
            eprintln!("address completion: {e}");
        }
    });
}

/// Up to `limit` addresses matching `query`, best ranked first.
///
/// Triggers background warming on first use.
pub fn complete_address(query: &str, limit: usize) -> Vec<String> {
    warm_addresses();
    let entries = index().entries.clone();
    matches(&entries, query, limit)
}

fn matches(entries: &[Entry], query: &str, limit: usize) -> Vec<String> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<(u64, &Entry)> = entries
        .iter()
        .filter_map(|e| {
            let mut bonus = 0;
            for w in &words {
                let level = if e.hay.starts_with(w.as_str()) {
                    4
                } else if starts_a_word(&e.hay, w) {
                    2
                } else if e.hay.contains(w.as_str()) {
                    1
                } else {
                    return None;
                };
                if bonus == 0 {
                    bonus = level;
                }
            }
            Some((e.score * bonus, e))
        })
        .collect();
    hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.display.cmp(&b.1.display)));
    hits.into_iter()
        .take(limit)
        .map(|(_, e)| e.display.clone())
        .collect()
}

/// `w` starts a word of `hay` (after a space, dot, `@`, `-`, `_`, `<`, or `"`).
fn starts_a_word(hay: &str, w: &str) -> bool {
    hay.match_indices(w)
        .any(|(i, _)| i == 0 || hay[..i].ends_with([' ', '.', '@', '-', '_', '<', '"']))
}

#[derive(Deserialize)]
struct Found {
    #[serde(default)]
    name: String,
    address: String,
    #[serde(default)]
    count: u64,
}

fn build() -> Result<Vec<Entry>, String> {
    let mine = my_addresses()?;
    let from_me = mine
        .iter()
        .map(|a| format!("from:\"{}\"", a.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" or ");
    let mut by_addr: HashMap<String, (String, String, u64)> = HashMap::new();
    let mut add = |found: Vec<Found>, weight: u64| {
        for f in found {
            let key = f.address.trim().to_lowercase();
            if key.is_empty() || mine.contains(&key) || automated(&key) {
                continue;
            }
            let e = by_addr
                .entry(key)
                .or_insert_with(|| (String::new(), f.address.trim().to_string(), 0));
            if e.0.is_empty() {
                e.0 = clean_name(&f.name, &f.address);
            }
            e.2 += f.count.max(1) * weight;
        }
    };
    if !from_me.is_empty() {
        add(
            notmuch_address(&["--output=recipients"], &from_me)?,
            WROTE_TO,
        );
    }
    add(notmuch_address(&["--output=sender"], "*")?, 1);
    let me = my_name();
    for a in &mine {
        by_addr
            .entry(a.clone())
            .or_insert_with(|| (me.clone(), a.clone(), WROTE_TO));
    }
    Ok(by_addr
        .into_values()
        .map(|(name, addr, score)| {
            let display = match addr.parse() {
                Ok(a) if !name.is_empty() => Mailbox::new(Some(name.clone()), a).to_string(),
                _ => addr.clone(),
            };
            let hay = if name.is_empty() {
                addr.clone()
            } else {
                format!("{name} <{addr}>")
            };
            Entry {
                hay: hay.to_lowercase(),
                display,
                score,
            }
        })
        .collect())
}

fn notmuch_address(output: &[&str], query: &str) -> Result<Vec<Found>, String> {
    let out = Command::new("notmuch")
        .args([
            "address",
            "--format=json",
            "--output=count",
            "--deduplicate=address",
        ])
        .args(output)
        .arg("--")
        .arg(query)
        .output()
        .map_err(|e| format!("could not run notmuch: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "notmuch address failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())
}

fn my_name() -> String {
    notmuch_db::open_ro()
        .ok()
        .and_then(|db| db.config(ConfigKey::UserName))
        .map(|n| n.trim().to_string())
        .unwrap_or_default()
}

pub(crate) fn my_addresses() -> Result<Vec<String>, String> {
    let db = notmuch_db::open_ro().map_err(|e| e.to_string())?;
    let mut v: Vec<String> = db.config(ConfigKey::PrimaryEmail).into_iter().collect();
    v.extend(
        db.config_values(ConfigKey::OtherEmail)
            .into_iter()
            .flatten(),
    );
    Ok(v.into_iter()
        .map(|a| a.trim().to_lowercase())
        .filter(|a| !a.is_empty())
        .collect())
}

/// Automated sender addresses nobody writes to.
fn automated(addr: &str) -> bool {
    let local = addr.split('@').next().unwrap_or("");
    let local: String = local
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    [
        "noreply",
        "donotreply",
        "mailerdaemon",
        "postmaster",
        "bounce",
        "bounces",
    ]
    .iter()
    .any(|p| local.starts_with(p))
        || local.contains("noreply")
}

/// Display name worth keeping: not the address itself, no wrapping quotes.
fn clean_name(name: &str, addr: &str) -> String {
    let n = name.trim().trim_matches(['"', '\'']).trim();
    if n.eq_ignore_ascii_case(addr.trim()) {
        String::new()
    } else {
        n.to_string()
    }
}

/// Extract the comma-delimited address token surrounding `cursor_byte` in `text`.
///
/// Returns `(token_start_byte, token_end_byte, trimmed_query_before_cursor)`.
pub fn active_address_token(text: &str, cursor_byte: usize) -> (usize, usize, String) {
    let caret = cursor_byte.min(text.len());
    let before_caret = &text[..caret];
    let start = before_caret.rfind(',').map(|i| i + 1).unwrap_or(0);
    let end = text[caret..]
        .find(',')
        .map(|i| caret + i)
        .unwrap_or(text.len());
    let query = text[start..caret].trim().to_string();
    (start, end, query)
}

/// Replace the active address token at `cursor_byte` with `chosen` + `", "`.
///
/// Returns `(new_text, new_cursor_byte)`.
pub fn accept_address_completion(text: &str, cursor_byte: usize, chosen: &str) -> (String, usize) {
    let (start, end, _) = active_address_token(text, cursor_byte);
    let before = &text[..start];
    let after = text[end..].trim_start_matches([',', ' ', '\t']);
    let sep = if before.trim().is_empty() { "" } else { " " };
    let head = format!("{before}{sep}{chosen}, ");
    let new_cursor = head.len();
    let new_text = format!("{head}{after}");
    (new_text, new_cursor)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(display: &str, score: u64) -> Entry {
        Entry {
            display: display.into(),
            hay: display.to_lowercase(),
            score,
        }
    }

    #[::core::prelude::v1::test]
    fn matching_and_ranking() {
        let entries = vec![
            entry("Ivan Petrov <ivan@example.invalid>", 10),
            entry("Maria Ivanova <maria@example.invalid>", 15),
            entry("Shop <orders@ivanshop.example>", 12),
            entry("Z <zivan@example.invalid>", 20),
            entry("bob@example.invalid", 1),
        ];
        assert_eq!(
            matches(&entries, "iva", 10),
            vec![
                "Ivan Petrov <ivan@example.invalid>",
                "Maria Ivanova <maria@example.invalid>",
                "Shop <orders@ivanshop.example>",
                "Z <zivan@example.invalid>",
            ]
        );
        assert_eq!(
            matches(&entries, "ivan pet", 10),
            vec!["Ivan Petrov <ivan@example.invalid>"]
        );
        assert_eq!(matches(&entries, "BOB", 10), vec!["bob@example.invalid"]);
        assert_eq!(matches(&entries, "  ", 10), Vec::<String>::new());
        assert_eq!(matches(&entries, "example", 1).len(), 1);
    }

    #[::core::prelude::v1::test]
    fn automated_addresses_and_names() {
        assert!(automated("no-reply@x.com"));
        assert!(automated("noreply-abc@x.com"));
        assert!(automated("mailer-daemon@x.com"));
        assert!(automated("info-noreply@x.com"));
        assert!(!automated("norbert@x.com"));
        assert_eq!(clean_name("\"Ann\"", "a@x"), "Ann");
        assert_eq!(clean_name("a@x", "a@x"), "");
    }

    #[::core::prelude::v1::test]
    fn active_token_and_accept_handles_multiple_recipients() {
        let s = "Alice <a@x>, iv";
        let (start, end, q) = active_address_token(s, s.len());
        assert_eq!((start, end, q.as_str()), (12, 15, "iv"));

        let (out, caret) =
            accept_address_completion(s, s.len(), "Ivan Petrov <ivan@example.invalid>");
        assert_eq!(out, "Alice <a@x>, Ivan Petrov <ivan@example.invalid>, ");
        assert_eq!(caret, out.len());

        // Mid-string edit before a trailing recipient
        let s2 = "iv, Bob <b@x>";
        let (out2, caret2) = accept_address_completion(s2, 2, "Ivan <i@x>");
        assert_eq!(out2, "Ivan <i@x>, Bob <b@x>");
        assert_eq!(caret2, "Ivan <i@x>, ".len());
    }

    #[::core::prelude::v1::test]
    fn a_poisoned_index_still_answers_and_a_panicked_build_can_retry() {
        index().building = true;
        // A panic while holding the lock poisons it ...
        let _ = std::thread::spawn(|| {
            let _ix = INDEX.lock().unwrap();
            panic!("poison the index");
        })
        .join();
        assert!(INDEX.is_poisoned());
        // ... yet the index can still be read.
        let _ = index().entries.clone();
        // A build that panics clears `building` as it unwinds.
        let _ = std::thread::spawn(|| {
            let _building = Building;
            panic!("build failed");
        })
        .join();
        assert!(!index().building);
    }
}
