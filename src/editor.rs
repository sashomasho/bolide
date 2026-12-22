//! External editor for the composer (`[compose] editor`, else `$VISUAL` /
//! `$EDITOR` in a terminal).
//!
//! Writes the message body to a private `0600` file inside a `0700` temp
//! directory (`$XDG_RUNTIME_DIR/bolide/compose`), spawns the editor, waits
//! for it to exit, reads back the updated body, and removes the temp file.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

/// Terminals probed on `PATH` when `$TERMINAL` is unset (order: lightweight Wayland first).
const TERMINALS: &[(&str, &[&str])] = &[
    ("foot", &["--"]),
    ("kitty", &["--"]),
    ("alacritty", &["-e"]),
    ("ghostty", &["-e"]),
    ("wezterm", &["start", "--"]),
    ("konsole", &["-e"]),
    ("gnome-terminal", &["--"]),
    ("xterm", &["-e"]),
];

/// Open `text` in the configured external editor (blocking) and return the edited text.
pub fn edit_externally(text: &str, configured_editor: Option<&str>) -> Result<String, String> {
    let path = write_temp(text)?;
    let _cleanup = TempGuard(&path);

    let mut cmd = build_command(configured_editor, &path)?;
    let status = cmd
        .status()
        .map_err(|e| format!("failed to launch external editor: {e}"))?;
    if !status.success() {
        return Err(format!("external editor exited with {status}"));
    }

    let raw = fs::read_to_string(&path)
        .map_err(|e| format!("could not read edited file {}: {e}", path.display()))?;
    Ok(raw.replace("\r\n", "\n"))
}

struct TempGuard<'a>(&'a Path);
impl Drop for TempGuard<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0);
    }
}

fn temp_dir() -> Result<PathBuf, String> {
    let base = match std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        Some(r) => PathBuf::from(r).join("bolide").join("compose"),
        None => std::env::temp_dir()
            .join(format!("bolide-{}", std::process::id()))
            .join("compose"),
    };
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(&base)
        .map_err(|e| format!("could not create {}: {e}", base.display()))?;
    Ok(base)
}

fn write_temp(text: &str) -> Result<PathBuf, String> {
    let dir = temp_dir()?;
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!("draft-{}-{n}.eml", std::process::id()));
    let mut o = OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o
        .open(&path)
        .map_err(|e| format!("could not create {}: {e}", path.display()))?;
    f.write_all(text.as_bytes())
        .map_err(|e| format!("could not write {}: {e}", path.display()))?;
    Ok(path)
}

/// Build the `Command` to edit `path`.
///
/// - If `configured` is set, run it via `sh -c` with `"$1"` bound to `path`
///   (`%f` replaced by `"$1"`, otherwise `"$1"` appended).
/// - Otherwise run `$VISUAL` / `$EDITOR` (default `vi`) inside `$TERMINAL` or
///   the first terminal found on `PATH`.
fn build_command(configured: Option<&str>, path: &Path) -> Result<Command, String> {
    if let Some(raw) = configured.map(str::trim).filter(|s| !s.is_empty()) {
        let script = expand_command(raw);
        let mut c = Command::new("sh");
        c.args(["-c", &script, "bolide-editor"]).arg(path);
        return Ok(c);
    }

    let editor = std::env::var("VISUAL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var("EDITOR")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| "vi".to_string());

    let (term, term_args) = detect_terminal().ok_or_else(|| {
        "no terminal emulator found ($TERMINAL unset); set [compose] editor in config.toml"
            .to_string()
    })?;

    let mut c = Command::new(term);
    c.args(term_args);
    // Run the editor through sh so `$EDITOR` with flags (e.g. "nvim -c 'set ft=mail'") works.
    c.args(["sh", "-c", &format!("{editor} \"$1\""), "bolide-editor"])
        .arg(path);
    Ok(c)
}

fn expand_command(raw: &str) -> String {
    if raw.contains("%f") {
        raw.replace("%f", "\"$1\"")
    } else {
        format!("{raw} \"$1\"")
    }
}

fn detect_terminal() -> Option<(String, Vec<String>)> {
    if let Ok(t) = std::env::var("TERMINAL") {
        let t = t.trim();
        if !t.is_empty() {
            let mut parts = t.split_whitespace().map(str::to_string);
            if let Some(prog) = parts.next() {
                let mut args: Vec<String> = parts.collect();
                if args.is_empty() {
                    if let Some((_, def)) = TERMINALS.iter().find(|(n, _)| *n == prog) {
                        args.extend(def.iter().map(|s| (*s).to_string()));
                    } else {
                        args.push("-e".to_string());
                    }
                }
                return Some((prog, args));
            }
        }
    }
    for (name, args) in TERMINALS {
        if on_path(name) {
            return Some((
                (*name).to_string(),
                args.iter().map(|s| (*s).to_string()).collect(),
            ));
        }
    }
    None
}

fn on_path(prog: &str) -> bool {
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&paths).any(|dir| {
        let p = dir.join(prog);
        p.is_file()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn expand_command_handles_placeholder_and_append() {
        assert_eq!(expand_command("kitty -- nvim %f"), "kitty -- nvim \"$1\"");
        assert_eq!(expand_command("code --wait"), "code --wait \"$1\"");
    }

    #[::core::prelude::v1::test]
    fn edit_externally_roundtrips_and_cleans_up() {
        let out =
            edit_externally("hello\n", Some("sh -c 'printf \"world\\n\" >> \"$0\"' %f")).unwrap();
        assert_eq!(out, "hello\nworld\n");
    }
}
