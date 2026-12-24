//! Where Bolide keeps its files.

use std::path::PathBuf;

/// The app's name in config, state and runtime paths, and its window app id.
pub const APP_DIR: &str = "bolide";

/// Bolide's state folder: `$XDG_STATE_HOME/bolide` or `~/.local/state/bolide`.
pub fn state_dir() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let home = std::env::var_os("HOME").unwrap_or_default();
            PathBuf::from(home).join(".local").join("state")
        });
    base.join(APP_DIR)
}
