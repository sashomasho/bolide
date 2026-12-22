//! Finding and loading the config file.

use std::path::{Path, PathBuf};

use super::sections::{
    parse_attachments, parse_compose, parse_crypto, parse_database, parse_display, parse_keys,
    parse_searches, parse_tag_colors, parse_tag_icons, warn_status_tags_without_icons,
};
use super::*;

/// The app's name in config, state and runtime paths, and its window app id.
pub const APP_DIR: &str = "bolide";

/// Default config path: `$XDG_CONFIG_HOME/bolide/config.toml` or
/// `~/.config/bolide/config.toml`.
pub fn default_config_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        })
        .unwrap_or_else(|| PathBuf::from("."));
    base.join(APP_DIR).join("config.toml")
}

/// Load config from `explicit_path` (if passed via `--config`) or the default
/// XDG path. Missing default files silently return `AppConfig::default()`.
pub fn load_config(explicit_path: Option<&Path>) -> AppConfig {
    let (path, must_exist) = match explicit_path {
        Some(p) => (p.to_path_buf(), true),
        None => (default_config_path(), false),
    };

    let content = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound && !must_exist => {
            return AppConfig {
                path,
                ..AppConfig::default()
            };
        }
        Err(err) => {
            return AppConfig {
                path: path.clone(),
                errors: vec![format!("Could not read {}: {err}", path.display())],
                ..AppConfig::default()
            };
        }
    };

    parse_config_str(&content, path)
}

/// Parse TOML config text into an `AppConfig`, collecting per-entry warnings
/// without aborting valid entries.
pub fn parse_config_str(src: &str, path: PathBuf) -> AppConfig {
    let mut cfg = AppConfig {
        path,
        ..AppConfig::default()
    };

    let root: toml::Value = match toml::from_str(src) {
        Ok(v) => v,
        Err(err) => {
            cfg.errors.push(format!("Config TOML syntax error: {err}"));
            return cfg;
        }
    };

    let Some(table) = root.as_table() else {
        cfg.errors
            .push("Config root must be a TOML table".to_string());
        return cfg;
    };

    // Warn on unknown top-level keys to catch typos early.
    for key in table.keys() {
        if !matches!(
            key.as_str(),
            "searches"
                | "display"
                | "tag-colors"
                | "tag-icons"
                | "attachments"
                | "database"
                | "compose"
                | "keys"
                | "part-filter"
                | "crypto"
                | "themes"
        ) {
            cfg.errors.push(format!("Unknown config section `[{key}]`"));
        }
    }

    if let Some(val) = table.get("searches") {
        parse_searches(val, &mut cfg);
    }
    // Before `[display]`, whose `theme` may name one of them.
    if let Some(val) = table.get("themes") {
        let dir = cfg.path.parent().map(Path::to_path_buf).unwrap_or_default();
        cfg.user_themes = crate::themes::parse_user_themes(val, &dir, &mut cfg.errors);
    }
    if let Some(val) = table.get("display") {
        parse_display(val, &mut cfg);
    }
    if let Some(val) = table.get("tag-colors") {
        parse_tag_colors(val, &mut cfg);
    }
    if let Some(val) = table.get("tag-icons") {
        parse_tag_icons(val, &mut cfg);
    }
    warn_status_tags_without_icons(&mut cfg);
    if let Some(val) = table.get("attachments") {
        parse_attachments(val, &mut cfg);
    }
    if let Some(val) = table.get("database") {
        parse_database(val, &mut cfg);
    }
    if let Some(val) = table.get("compose") {
        parse_compose(val, &mut cfg);
    }
    if let Some(val) = table.get("keys") {
        parse_keys(val, &mut cfg);
    }
    if let Some(val) = table.get("crypto") {
        parse_crypto(val, &mut cfg);
    }
    if let Some(val) = table.get("part-filter") {
        cfg.part_filters = crate::filters::parse(val, &mut cfg.errors);
    }

    cfg
}

pub(crate) fn expand_tilde_path(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty())
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(raw)
}
