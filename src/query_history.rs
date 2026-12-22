//! Queries typed into the search bar, for walking back through them.
//!
//! Kept in `$XDG_STATE_HOME/bolide/query-history` (default
//! `~/.local/state/bolide/query-history`): one query per line, oldest
//! first, at most [`MAX`]. Each save re-reads the file, so several windows add
//! to it without dropping each other's entries; the write goes to a temporary
//! file renamed over the old one. Losing the file only loses the history.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// Most queries kept.
const MAX: usize = 200;

fn path() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").unwrap_or_default();
            PathBuf::from(home).join(".local").join("state")
        });
    base.join(crate::config::APP_DIR).join("query-history")
}

/// The saved queries, oldest first (empty when there is no file yet).
pub fn load() -> Vec<String> {
    load_from(&path())
}

fn load_from(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .map(|s| {
            s.lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// Add `query` as the newest entry. Errors are reported on stderr only.
pub fn record(query: &str) {
    if let Err(e) = record_in(&path(), query) {
        eprintln!("query history: {e}");
    }
}

fn record_in(path: &Path, query: &str) -> Result<(), String> {
    let query = query.trim();
    if query.is_empty() || query.contains('\n') {
        return Ok(());
    }
    let history = remember(load_from(path), query, MAX);
    let dir = path.parent().ok_or("no parent directory")?;
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?;

    let tmp = dir.join(format!(".query-history.{}.tmp", std::process::id()));
    let mut o = fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o
        .open(&tmp)
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
    let mut text = history.join("\n");
    text.push('\n');
    f.write_all(text.as_bytes())
        .and_then(|_| f.sync_all())
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// `history` with `query` as the newest entry (an older copy moved, not
/// repeated), keeping the newest `max`.
pub fn remember(mut history: Vec<String>, query: &str, max: usize) -> Vec<String> {
    history.retain(|h| h != query);
    history.push(query.to_string());
    let drop = history.len().saturating_sub(max);
    history.drain(..drop);
    history
}

/// fish-style history search: the next entry (older for `dir` -1, newer for
/// +1) from position `from` that starts with `prefix` and differs from
/// `shown`. `history` is oldest first; `from == history.len()` means "not
/// browsing". Going newer past the end returns `history.len()` (back to what
/// was typed); `None` when there is nowhere to go.
pub fn step(
    history: &[String],
    from: usize,
    dir: isize,
    prefix: &str,
    shown: &str,
) -> Option<usize> {
    let mut i = from as isize + dir;
    while i >= 0 && (i as usize) < history.len() {
        let h = &history[i as usize];
        if h.starts_with(prefix) && h != shown {
            return Some(i as usize);
        }
        i += dir;
    }
    (dir > 0 && from < history.len()).then_some(history.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(xs: &[&str]) -> Vec<String> {
        xs.iter().map(|s| s.to_string()).collect()
    }

    #[::core::prelude::v1::test]
    fn remember_moves_repeats_and_caps() {
        let h = remember(v(&["a", "b", "c"]), "a", 3);
        assert_eq!(h, v(&["b", "c", "a"]));
        let h = remember(h, "d", 3);
        assert_eq!(h, v(&["c", "a", "d"]));
    }

    #[::core::prelude::v1::test]
    fn step_walks_matching_entries_and_back_to_typed() {
        let h = v(&["tag:inbox", "from:bob", "tag:todo", "tag:todo and x"]);
        let n = h.len();
        // Older from "not browsing", skipping what is already shown.
        assert_eq!(step(&h, n, -1, "tag:", "tag:todo and x"), Some(2));
        assert_eq!(step(&h, 2, -1, "tag:", "tag:todo"), Some(0));
        assert_eq!(step(&h, 0, -1, "tag:", "tag:inbox"), None);
        // Newer again, then past the end back to what was typed.
        assert_eq!(step(&h, 0, 1, "tag:", "tag:inbox"), Some(2));
        assert_eq!(step(&h, 3, 1, "tag:", "tag:todo and x"), Some(n));
        // Not browsing: nothing newer.
        assert_eq!(step(&h, n, 1, "", ""), None);
    }

    #[::core::prelude::v1::test]
    fn record_writes_one_query_per_line() {
        let dir = std::env::temp_dir().join(format!("bolide-qh-test-{}", std::process::id()));
        let path = dir.join("query-history");
        let _ = fs::remove_dir_all(&dir);
        record_in(&path, " tag:inbox ").unwrap();
        record_in(&path, "from:bob").unwrap();
        record_in(&path, "tag:inbox").unwrap();
        record_in(&path, "   ").unwrap();
        assert_eq!(load_from(&path), v(&["from:bob", "tag:inbox"]));
        let _ = fs::remove_dir_all(&dir);
    }
}
