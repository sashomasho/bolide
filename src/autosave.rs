//! Crash and sudden-quit recovery for compose tabs.
//!
//! Unsent edits are written locally to `$XDG_STATE_HOME/bolide/autosave`
//! (default `~/.local/state/bolide/autosave`, mode `0700`, files `0600`)
//! using atomic write-and-rename so a crash mid-write keeps the previous copy.
//! Nothing touches the mail server or notmuch database.
//!
//! Files are removed once the message is sent, saved as a draft, or explicitly
//! discarded. Anything left over when the app starts next is reopened in a
//! compose tab automatically.

use crate::compose::{ComposeStart, Draft};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static KEY_SEQ: AtomicU64 = AtomicU64::new(0);

/// Serialized payload stored in `<key>.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutosaveRecord {
    pub start: ComposeStart,
    pub draft: Box<Draft>,
}

/// An autosaved message discovered on startup.
#[derive(Clone, Debug)]
pub struct Autosaved {
    pub key: String,
    pub record: AutosaveRecord,
}

/// Generate a safe, unique autosave key (`<epoch_ms>-<pid>-<seq>`).
pub fn new_key() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let seq = KEY_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{ms}-{}-{seq}", std::process::id())
}

fn dir() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").unwrap_or_default();
            PathBuf::from(home).join(".local").join("state")
        });
    base.join(crate::config::APP_DIR).join("autosave")
}

/// Keys must contain only ASCII alphanumerics and `-` so they stay inside the autosave dir.
fn path_in(base: &Path, key: &str) -> Result<PathBuf, String> {
    if key.is_empty()
        || key.len() > 64
        || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err(format!("bad autosave key {key:?}"));
    }
    Ok(base.join(format!("{key}.json")))
}

/// Atomically write (or replace) an unsent message snapshot (`0700` dir, `0600` file).
pub fn write(key: &str, record: &AutosaveRecord) -> Result<(), String> {
    write_in(&dir(), key, record)
}

fn write_in(base: &Path, key: &str, record: &AutosaveRecord) -> Result<(), String> {
    let path = path_in(base, key)?;
    let content = serde_json::to_vec(record).map_err(|e| format!("autosave serialize: {e}"))?;

    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(base)
        .map_err(|e| format!("{}: {e}", base.display()))?;

    let tmp = base.join(format!(".{key}.tmp"));
    let mut o = fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o
        .open(&tmp)
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
    f.write_all(&content)
        .and_then(|_| f.sync_all())
        .map_err(|e| e.to_string())?;
    fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Remove one autosave file; missing file is OK.
pub fn remove(key: &str) -> Result<(), String> {
    remove_in(&dir(), key)
}

fn remove_in(base: &Path, key: &str) -> Result<(), String> {
    match fs::remove_file(path_in(base, key)?) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

/// List all left-over autosaved messages (oldest first). Unreadable files are skipped
/// and left in place so nothing is silently lost.
pub fn list() -> Result<Vec<Autosaved>, String> {
    list_in(&dir())
}

fn list_in(base: &Path) -> Result<Vec<Autosaved>, String> {
    let entries = match fs::read_dir(base) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    let mut out: Vec<(u64, Autosaved)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(key) = name.strip_suffix(".json") else {
            continue;
        };
        if path_in(base, key).is_err() {
            continue;
        }
        let Ok(raw) = fs::read(entry.path()) else {
            continue;
        };
        let Ok(record) = serde_json::from_slice::<AutosaveRecord>(&raw) else {
            continue;
        };
        let modified = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_millis() as u64);
        out.push((
            modified,
            Autosaved {
                key: key.to_string(),
                record,
            },
        ));
    }
    out.sort_by_key(|(m, _)| *m);
    Ok(out.into_iter().map(|(_, a)| a).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn autosave_keys_stay_inside_folder() {
        let base = PathBuf::from("/tmp/bolide-autosave-key-test");
        assert!(path_in(&base, "1732630000000-123-0").is_ok());
        for bad in ["", "../x", "a/b", "a.json", ".", "x y"] {
            assert!(path_in(&base, bad).is_err(), "{bad:?}");
        }
    }

    #[::core::prelude::v1::test]
    fn autosave_write_list_remove_roundtrip() {
        let base = std::env::temp_dir().join(format!("bolide-autosave-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);

        let rec = AutosaveRecord {
            start: ComposeStart::Reply {
                message_id: "m1@example".into(),
                thread_id: "0001".into(),
                all: true,
            },
            draft: Box::new(Draft {
                from: "Alex <a@example.com>".into(),
                to: "Bob <b@example.com>".into(),
                subject: "Re: Test".into(),
                body: "Half-written reply".into(),
                ..Draft::default()
            }),
        };
        let key = new_key();
        write_in(&base, &key, &rec).unwrap();

        let found = list_in(&base).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].key, key);
        assert_eq!(found[0].record, rec);

        remove_in(&base, &key).unwrap();
        assert!(list_in(&base).unwrap().is_empty());
        // Removing again is a no-op.
        remove_in(&base, &key).unwrap();

        let _ = fs::remove_dir_all(&base);
    }
}
