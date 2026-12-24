//! Part filters (`[[part-filter]]`): a command that turns a message part into
//! text shown under the message, like mailcap's `copiousoutput`, for parts the
//! app does not show itself (a PDF, a diff, …):
//!
//! ```toml
//! [[part-filter]]
//! mime = "text/calendar"            # or a list; "text/*" matches a whole type
//! name = "*.ics"                    # file name globs (optional; either may match)
//! command = "~/.config/bolide/filters/ics.py"
//! ```
//!
//! The part's decoded content goes to the command's stdin (`sh -c`; text
//! parts as UTF-8), with `BOLIDE_MIME` and `BOLIDE_FILENAME` set; its
//! stdout is shown as plain text. A part that is in the message more than
//! once (Google sends an invite as the alternative and as `invite.ics`) shows
//! once. A calendar part a filter matches shows the filter's output instead
//! of the built-in event card.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

use mail_parser::{Message, PartKind};

use crate::mail::message::part_mime;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PartFilter {
    /// Content types, lowercased: "type/subtype" or "type/*".
    pub mime: Vec<String>,
    /// File name globs (`*`, `?`), lowercased.
    pub name: Vec<String>,
    pub command: String,
}

/// A filtered part as shown.
#[derive(Debug, Clone, PartialEq)]
pub struct FilteredPart {
    /// The part's file name, if it has one.
    pub name: Option<String>,
    pub mime: String,
    pub command: String,
    /// The command's output ("" when it failed).
    pub text: String,
    /// Why it failed: exit status or timeout, and what it wrote to stderr.
    pub error: Option<String>,
}

/// Output beyond this is cut.
const MAX_OUTPUT: usize = 1 << 20;
/// A filter running longer is killed.
const TIMEOUT: Duration = Duration::from_secs(10);

/// The filters of the loaded config (set on load and reload).
static ACTIVE: RwLock<Vec<PartFilter>> = RwLock::new(Vec::new());

// These locks are taken past a poisoning panic elsewhere: every update
// leaves them whole, so the filters and the cache keep working.

fn active_read() -> RwLockReadGuard<'static, Vec<PartFilter>> {
    ACTIVE.read().unwrap_or_else(PoisonError::into_inner)
}

fn active_write() -> RwLockWriteGuard<'static, Vec<PartFilter>> {
    ACTIVE.write().unwrap_or_else(PoisonError::into_inner)
}

pub fn set_active(filters: Vec<PartFilter>) {
    *active_write() = filters;
}

pub fn active() -> Vec<PartFilter> {
    active_read().clone()
}

/// `[[part-filter]]` entries; problems go to `errors`.
pub fn parse(v: &toml::Value, errors: &mut Vec<String>) -> Vec<PartFilter> {
    let Some(entries) = v.as_array() else {
        errors.push("`part-filter` must be a list of `[[part-filter]]` tables".into());
        return Vec::new();
    };
    let mut out = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let Some(t) = e.as_table() else {
            errors.push(format!("`part-filter[{i}]` must be a table"));
            continue;
        };
        let list = |k: &str, errors: &mut Vec<String>| -> Vec<String> {
            let items: Vec<&toml::Value> = match t.get(k) {
                None => return Vec::new(),
                Some(toml::Value::Array(a)) => a.iter().collect(),
                Some(v) => vec![v],
            };
            items
                .into_iter()
                .filter_map(
                    |v| match v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        Some(s) => Some(s.to_lowercase()),
                        None => {
                            errors.push(format!("`part-filter[{i}].{k}` must be text, got {v}"));
                            None
                        }
                    },
                )
                .collect()
        };
        let mime = list("mime", errors);
        let name = list("name", errors);
        if let Some(bad) = mime.iter().find(|m| m.split('/').count() != 2) {
            errors.push(format!(
                "`part-filter[{i}].mime` must be \"type/subtype\" or \"type/*\", got {bad:?}"
            ));
            continue;
        }
        let Some(command) = t
            .get("command")
            .and_then(|c| c.as_str())
            .map(str::trim)
            .filter(|c| !c.is_empty())
        else {
            errors.push(format!("`part-filter[{i}]` needs a `command`"));
            continue;
        };
        if mime.is_empty() && name.is_empty() {
            errors.push(format!(
                "`part-filter[{i}]` needs a `mime` or a `name` to match"
            ));
            continue;
        }
        for k in t.keys() {
            if !matches!(k.as_str(), "mime" | "name" | "command") {
                errors.push(format!("Unknown key `part-filter[{i}].{k}`"));
            }
        }
        out.push(PartFilter {
            mime,
            name,
            command: command.to_string(),
        });
    }
    out
}

impl PartFilter {
    pub fn matches(&self, mime: &str, name: Option<&str>) -> bool {
        let mime = mime.to_ascii_lowercase();
        self.mime.iter().any(|m| match m.strip_suffix("/*") {
            Some(ty) => mime.split('/').next() == Some(ty),
            None => *m == mime,
        }) || name.is_some_and(|n| {
            let n = n.to_lowercase();
            self.name.iter().any(|g| glob(g, &n))
        })
    }
}

/// Whether one of the active filters takes this part (the calendar card
/// leaves such parts to it).
pub fn claims(mime: &str, name: Option<&str>) -> bool {
    active_read().iter().any(|f| f.matches(mime, name))
}

/// `*` and `?` wildcards (both sides lowercased by the caller).
fn glob(pattern: &str, s: &str) -> bool {
    let (p, s): (Vec<char>, Vec<char>) = (pattern.chars().collect(), s.chars().collect());
    // Backtracking over the last `*`.
    let (mut pi, mut si, mut star, mut mark) = (0, 0, None, 0);
    while si < s.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == s[si]) {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = si;
            pi += 1;
        } else if let Some(st) = star {
            pi = st + 1;
            mark += 1;
            si = mark;
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// A part to filter: which filter, its name, type and content.
struct Matched<'f> {
    filter: &'f PartFilter,
    name: Option<String>,
    mime: String,
    content: Vec<u8>,
}

/// The parts of `msg` some filter matches (the first that does), in order,
/// each content once. Containers are skipped.
fn matching<'f>(msg: &Message, filters: &'f [PartFilter]) -> Vec<Matched<'f>> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for p in msg.parts() {
        if matches!(p.kind(), PartKind::Multipart | PartKind::Message(_))
            || crate::mail::crypto::inside_encrypted(&p)
        {
            continue;
        }
        let mime = part_mime(&p);
        let name = p.attachment_name().map(str::to_string);
        let Some(filter) = filters.iter().find(|f| f.matches(&mime, name.as_deref())) else {
            continue;
        };
        let content = match p.kind() {
            PartKind::Text | PartKind::Html => p
                .text()
                .map(|t| t.into_owned().into_bytes())
                .unwrap_or_default(),
            _ => p.decoded().into_owned(),
        };
        // The same event as alternative and attachment: line ends aside.
        let mut key: Vec<u8> = content.iter().copied().filter(|&b| b != b'\r').collect();
        key.truncate(
            key.len()
                - key
                    .iter()
                    .rev()
                    .take_while(|b| b.is_ascii_whitespace())
                    .count(),
        );
        if content.iter().all(u8::is_ascii_whitespace) || !seen.insert(key) {
            continue;
        }
        out.push(Matched {
            filter,
            name,
            mime,
            content,
        });
    }
    out
}

/// Runs `command` on `input`: its stdout, or why it failed.
fn run(command: &str, input: &[u8], mime: &str, name: Option<&str>) -> Result<String, String> {
    let mut child = Command::new("sh")
        .args(["-c", command])
        .env("BOLIDE_MIME", mime)
        .env("BOLIDE_FILENAME", name.unwrap_or(""))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{command}: {e}"))?;
    // Written and read on threads of their own: neither side blocks the other.
    let mut stdin = child.stdin.take();
    let input = input.to_vec();
    std::thread::spawn(move || {
        if let Some(s) = stdin.as_mut() {
            let _ = s.write_all(&input);
        }
    });
    let read_capped = |pipe: Option<Box<dyn Read + Send>>, cap: usize| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut kept = Vec::new();
            if let Some(mut s) = pipe {
                let mut buf = [0u8; 8192];
                while let Ok(n) = s.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    kept.extend_from_slice(&buf[..n.min(cap.saturating_sub(kept.len()))]);
                }
            }
            let _ = tx.send(kept);
        });
        rx
    };
    let stdout = read_capped(
        child
            .stdout
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
        MAX_OUTPUT,
    );
    let stderr = read_capped(
        child
            .stderr
            .take()
            .map(|s| Box::new(s) as Box<dyn Read + Send>),
        8 * 1024,
    );
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if start.elapsed() < TIMEOUT => std::thread::sleep(Duration::from_millis(15)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("stopped after {}s", TIMEOUT.as_secs()));
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    // A grandchild may still hold the pipes open: don't wait for it forever.
    let out = stdout
        .recv_timeout(Duration::from_secs(1))
        .unwrap_or_default();
    let err = stderr
        .recv_timeout(Duration::from_millis(200))
        .unwrap_or_default();
    if !status.success() {
        let err = String::from_utf8_lossy(&err);
        let err = err.trim();
        return Err(if err.is_empty() {
            status.to_string()
        } else {
            format!("{status}: {err}")
        });
    }
    Ok(String::from_utf8_lossy(&out).trim_end().to_string())
}

type CacheKey = (PathBuf, bool, Vec<PartFilter>);
/// Filtered parts by message file (and whether decrypted) and filters: a filter runs once per
/// message, not on every expand.
static CACHE: Mutex<Option<HashMap<CacheKey, Arc<Vec<FilteredPart>>>>> = Mutex::new(None);
const CACHE_MAX: usize = 200;

fn cache() -> MutexGuard<'static, Option<HashMap<CacheKey, Arc<Vec<FilteredPart>>>>> {
    CACHE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The message's parts the active filters match, filtered. Blocking: run it
/// off the UI thread.
pub fn filter_message(path: &Path) -> Arc<Vec<FilteredPart>> {
    let filters = active();
    if filters.is_empty() {
        return Arc::default();
    }
    let decrypted = crate::mail::crypto::decrypted(path).is_some();
    let key = (path.to_path_buf(), decrypted, filters.clone());
    if let Some(hit) = cache().as_ref().and_then(|c| c.get(&key).cloned()) {
        return hit;
    }
    let out = match crate::mail::crypto::read_message(path) {
        Ok(raw) => match crate::mail::message::parse_message(&raw) {
            Some(msg) => filter_parsed(&msg, &filters),
            None => Vec::new(),
        },
        Err(e) => {
            eprintln!("part filters: {}: {e}", path.display());
            Vec::new()
        }
    };
    let out = Arc::new(out);
    let mut cache = cache();
    let cache = cache.get_or_insert_with(HashMap::new);
    if cache.len() >= CACHE_MAX {
        cache.clear();
    }
    cache.insert(key, out.clone());
    out
}

fn filter_parsed(msg: &Message, filters: &[PartFilter]) -> Vec<FilteredPart> {
    matching(msg, filters)
        .into_iter()
        .map(|m| {
            let (text, error) = match run(&m.filter.command, &m.content, &m.mime, m.name.as_deref())
            {
                Ok(t) => (t, None),
                Err(e) => (String::new(), Some(e)),
            };
            FilteredPart {
                name: m.name,
                mime: m.mime,
                command: m.filter.command.clone(),
                text,
                error,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use mail_parser::MessageParser;

    fn filters(toml: &str) -> (Vec<PartFilter>, Vec<String>) {
        let doc: toml::Table = toml::from_str(toml).unwrap();
        let mut errors = Vec::new();
        (parse(&doc["part-filter"], &mut errors), errors)
    }

    #[::core::prelude::v1::test]
    fn config_takes_one_or_many_and_reports_the_rest() {
        let (f, errors) = filters(
            r#"
            [[part-filter]]
            mime = "Text/Calendar"
            command = "ics"
            [[part-filter]]
            mime = ["text/x-diff", "text/*"]
            name = "*.PATCH"
            command = "delta"
            [[part-filter]]
            mime = "text"
            command = "x"
            [[part-filter]]
            name = "*.pdf"
            [[part-filter]]
            command = "nothing to match"
            "#,
        );
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].mime, ["text/calendar"]);
        assert_eq!(f[1].name, ["*.patch"]);
        assert_eq!(errors.len(), 3, "{errors:?}");
    }

    #[::core::prelude::v1::test]
    fn matching_by_type_wildcard_or_name() {
        let f = PartFilter {
            mime: vec!["text/calendar".into(), "image/*".into()],
            name: vec!["*.ics".into()],
            command: String::new(),
        };
        assert!(f.matches("TEXT/Calendar", None));
        assert!(f.matches("image/png", None));
        assert!(f.matches("application/octet-stream", Some("Invite.ICS")));
        assert!(!f.matches("application/octet-stream", Some("invite.ics.txt")));
        assert!(!f.matches("text/plain", None));
        assert!(glob("a*b?c", "axxbyc") && glob("*", "") && !glob("a*b", "ac"));
    }

    const INVITE: &str = "From: a@b\r\nSubject: Meet\r\nMIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"m\"\r\n\r\n\
--m\r\nContent-Type: multipart/alternative; boundary=\"a\"\r\n\r\n\
--a\r\nContent-Type: text/plain\r\n\r\nYou are invited\r\n\
--a\r\nContent-Type: text/calendar; charset=\"UTF-8\"; method=REQUEST\r\n\r\n\
BEGIN:VCALENDAR\r\nSUMMARY:\u{dc}nder\r\nEND:VCALENDAR\r\n\
--a--\r\n\
--m\r\nContent-Type: application/ics; name=\"invite.ics\"\r\n\
Content-Disposition: attachment; filename=\"invite.ics\"\r\nContent-Transfer-Encoding: base64\r\n\r\n\
QkVHSU46VkNBTEVOREFSClNVTU1BUlk6w5xuZGVyCkVORDpWQ0FMRU5EQVIK\r\n\
--m--\r\n";

    #[::core::prelude::v1::test]
    fn the_same_event_twice_is_filtered_once() {
        let msg = MessageParser::default().parse(INVITE.as_bytes()).unwrap();
        let f = vec![PartFilter {
            mime: vec!["text/calendar".into()],
            name: vec!["*.ics".into()],
            command: String::new(),
        }];
        let m = matching(&msg, &f);
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].mime, "text/calendar");
        assert!(String::from_utf8_lossy(&m[0].content).contains("SUMMARY:\u{dc}nder"));
        // Only the attachment matches by name: it is found on its own.
        let f = vec![PartFilter {
            mime: vec![],
            name: vec!["*.ics".into()],
            command: String::new(),
        }];
        let m = matching(&msg, &f);
        assert_eq!((m.len(), m[0].name.as_deref()), (1, Some("invite.ics")));
    }

    #[::core::prelude::v1::test]
    fn filters_a_message_once_per_part_and_reports_failures() {
        let msg = MessageParser::default().parse(INVITE.as_bytes()).unwrap();
        let f = vec![
            PartFilter {
                mime: vec!["text/calendar".into()],
                name: vec![],
                command: "grep SUMMARY".into(),
            },
            PartFilter {
                mime: vec![],
                name: vec!["*.ics".into()],
                command: "exit 1".into(),
            },
        ];
        let out = filter_parsed(&msg, &f);
        // The attachment repeats the alternative: shown once, by the first filter.
        assert_eq!(out.len(), 1, "{out:?}");
        assert_eq!(out[0].text, "SUMMARY:\u{dc}nder");
        assert_eq!(out[0].error, None);
        let f = vec![PartFilter {
            mime: vec![],
            name: vec!["*.ics".into()],
            command: "exit 1".into(),
        }];
        let out = filter_parsed(&msg, &f);
        assert_eq!(out[0].name.as_deref(), Some("invite.ics"));
        assert!(
            out[0].error.as_deref().is_some_and(|e| e.contains('1')),
            "{out:?}"
        );
    }

    #[::core::prelude::v1::test]
    fn runs_the_command_on_the_part() {
        let out = run(
            "tr a-z A-Z; printf ' %s %s' \"$BOLIDE_MIME\" \"$BOLIDE_FILENAME\"",
            b"hello\n",
            "text/x",
            Some("f.txt"),
        );
        assert_eq!(out.unwrap(), "HELLO\n text/x f.txt");
        let err = run("echo oops >&2; exit 3", b"", "text/x", None).unwrap_err();
        assert!(err.contains('3') && err.contains("oops"), "{err}");
    }

    #[::core::prelude::v1::test]
    fn poisoned_locks_still_answer() {
        // Panics while holding the locks poison them ...
        let _ = std::thread::spawn(|| {
            // (Only a writer's panic poisons a RwLock.)
            let _active = ACTIVE.write().unwrap();
            let _cache = CACHE.lock().unwrap();
            panic!("poison the filter locks");
        })
        .join();
        assert!(ACTIVE.is_poisoned() && CACHE.is_poisoned());
        // ... yet the filters and the cache can still be used.
        let _ = active();
        let _ = claims("text/plain", None);
        let _ = cache().as_ref().map(HashMap::len);
    }
}
