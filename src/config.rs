//! Application configuration loaded from `$XDG_CONFIG_HOME/bolide/config.toml`
//! (default `~/.config/bolide/config.toml`, or overridden via `--config <PATH>`).
//!
//! Missing files silently produce defaults. Individual invalid values are
//! collected in `errors` and skipped so the rest of the config still applies.
//!
//! Stored as a GPUI `Global` (`AppConfig`) so every view can read display
//! preferences, saved searches, tag colors, and key overrides directly.

use crate::dates::{DEFAULT_RELATIVE_HOURS, TimeFormat};
use crate::icons;
use anyhow::Context as _;
use gpui_kit::*;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

mod colors;
mod edit;
mod sections;
pub use colors::parse_hex_rgb;
use colors::{hue_pill_colors, needs_dark_text, oklch_to_hsla, tag_hue};
pub use edit::{
    delete_saved_search_on_disk, reorder_saved_searches_on_disk, set_display_bool_on_disk,
    set_display_str_on_disk, set_display_u32_on_disk, upsert_saved_search_on_disk,
};
use sections::{
    parse_attachments, parse_compose, parse_crypto, parse_database, parse_display, parse_keys,
    parse_searches, parse_status_slot, parse_tag_colors, parse_tag_icons,
    warn_status_tags_without_icons,
};

/// Preferred color theme (`[display] theme`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ThemePref {
    #[default]
    Auto,
    Light,
    Dark,
    /// A named scheme: built in (`themes.rs`) or the user's (`[themes.*]`).
    Named(std::sync::Arc<crate::themes::Palette>),
}

impl ThemePref {
    /// The `[display] theme` value for this preference.
    pub fn name(&self) -> &str {
        match self {
            ThemePref::Auto => "auto",
            ThemePref::Light => "light",
            ThemePref::Dark => "dark",
            ThemePref::Named(p) => &p.name,
        }
    }

    /// The preference `name` stands for (as `[display] theme` reads it),
    /// among the built-in themes and the user's own (`user`).
    pub fn from_name(name: &str, user: &[std::sync::Arc<crate::themes::Palette>]) -> Option<Self> {
        match name.trim().to_lowercase().as_str() {
            "auto" => Some(ThemePref::Auto),
            "light" => Some(ThemePref::Light),
            "dark" => Some(ThemePref::Dark),
            other => crate::themes::find(other)
                .map(|p| std::sync::Arc::new(p.clone()))
                .or_else(|| user.iter().find(|p| p.name == other).cloned())
                .map(ThemePref::Named),
        }
    }
}

/// Default email body rendering preference.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BodyPref {
    #[default]
    Html,
    Text,
}

/// How status-tag icons are colored (`[display] icon-colors`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IconColors {
    /// Draw each status icon in its tag's color (`[tag-colors]` or hashed OKLCH hue).
    #[default]
    Tag,
    /// Draw all status icons in muted monochrome foreground.
    None,
}

/// Where and how thread-list status icons are placed (`[display] status-icons-position`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum StatusIconsPosition {
    /// Compact icons flush-right after Subject (slot 0 anchored on the right edge).
    #[default]
    End,
    /// Compact icons inline right before the tag pills (no empty placeholders).
    BeforeTags,
    /// Fixed-width aligned slots right before the tag pills (empty slots keep width).
    Fixed,
}

/// How roomy the stacked thread-list rows beside the preview pane are
/// (`[display] preview-row-spacing`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RowSpacing {
    Compact,
    #[default]
    Normal,
    Comfortable,
}

impl RowSpacing {
    /// Space above and below a row's lines together, in rems.
    pub fn padding_rem(self) -> f32 {
        match self {
            RowSpacing::Compact => 0.375,
            RowSpacing::Normal => 0.875,
            RowSpacing::Comfortable => 1.5,
        }
    }
}

/// Where the date sits in thread-list rows (`[display] date-position`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DatePosition {
    /// First column, before the authors.
    #[default]
    Start,
    /// Last column, after the subject.
    End,
}

/// What a thread view recipient chip shows (`[display] recipients`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RecipientForm {
    /// The name (the address on hover), or the address when there is none.
    #[default]
    Name,
    /// `Name <address>`.
    Full,
}

/// Default expanded sidebar width in base pixels (`140..=480`).
pub const DEFAULT_SIDEBAR_WIDTH_PX: u32 = 220;
/// Default thread-list Date column width in base pixels (`64..=200`).
pub const DEFAULT_DATE_WIDTH_PX: u32 = 88;
/// Default thread-list Authors+count column width in base pixels (`120..=560`).
pub const DEFAULT_AUTHORS_WIDTH_PX: u32 = 280;
/// Default thread-list width beside the preview pane in base pixels (`280..=1200`).
pub const DEFAULT_PREVIEW_LIST_WIDTH_PX: u32 = 440;
/// Default interval (in seconds) to poll notmuch for external changes (`0` disables).
pub const DEFAULT_POLL_SECONDS: u32 = 30;

/// Default `[display] status-icons` slots: one fixed-width slot per entry,
/// `"a|b"` means the first matching tag wins.
pub const DEFAULT_STATUS_ICONS: &[&str] =
    &["inbox", "replied|passed", "attachment", "encrypted|signed"];

/// Default `[display] hidden-tags`: `unread` renders as bold text. Tags with a
/// `status-icons` slot need no entry: they never show as pills.
pub const DEFAULT_HIDDEN_TAGS: &[&str] = &["unread"];

/// Saved search shown in the sidebar and quick-filter bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedSearch {
    pub name: String,
    pub query: String,
    /// Optional Lucide (or Material Symbols alias) icon name.
    pub icon: Option<String>,
    /// Optional collapsible sidebar group name.
    pub group: Option<String>,
    /// Optional key (sequence) opening it from anywhere, e.g. `"g i"`. Only
    /// set in config.toml by hand; editing the search keeps it.
    pub key: Option<String>,
}

/// Custom tag pill color from `[tag-colors]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TagColor {
    /// Hue in degrees (`0.0..360.0`); saturation/lightness adapt to light/dark theme.
    Hue(f32),
    /// Exact sRGB background color (`0xRRGGBB`) with auto-contrasted foreground.
    Exact { bg_rgb: u32, dark_text: bool },
}

/// Compose / send / draft / signature / external-editor settings from `[compose]`.
///
/// Mirrors `notmuch-tauri`'s `[compose]` schema so both clients can share the
/// same configuration verbatim.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ComposeConfig {
    /// Command mail is piped to (recipients passed after `--`).
    /// Default when `None`: `"msmtp --read-envelope-from"`.
    pub sendmail: Option<String>,
    /// Default folder for copies of sent mail (`notmuch insert --folder=...`).
    /// `None` or `""` skips saving a Sent copy.
    pub sent_folder: Option<String>,
    /// Per-From-address Sent folder overrides (lowercased email -> folder, `""` = skip).
    pub sent_folders: BTreeMap<String, String>,
    /// Default folder for saved drafts (`notmuch insert --folder=...`).
    pub drafts_folder: Option<String>,
    /// Per-From-address Drafts folder overrides (lowercased email -> folder).
    pub drafts_folders: BTreeMap<String, String>,
    /// Default signature text (from `signature` or loaded from `signature-file`).
    pub signature: Option<String>,
    /// Per-From-address signature overrides (lowercased email -> text, `""` = none).
    pub signatures: BTreeMap<String, String>,
    /// Start new messages, replies, and forwards with the signature inserted (default `false`).
    pub signature_on: bool,
    /// External editor command (`%f` replaced with file path, else appended).
    /// When `None`, uses `$VISUAL` / `$EDITOR` (or `vi`) in `$TERMINAL` or a detected terminal.
    pub editor: Option<String>,
}

/// Resolved application configuration.
#[derive(Clone, Debug)]
pub struct AppConfig {
    /// Resolved path of the config file (even if it didn't exist on disk).
    pub path: PathBuf,
    /// Saved searches from `[[searches]]` (empty → built-in defaults).
    pub searches: Vec<SavedSearch>,
    /// Theme preference from `[display] theme`.
    pub theme: ThemePref,
    /// The user's own themes (`[themes.<name>]`), listed after the built-in
    /// ones in the theme menu.
    pub user_themes: Vec<std::sync::Arc<crate::themes::Palette>>,
    /// Default UI zoom factor from `[display] zoom` (None → 1.0).
    pub zoom: Option<f32>,
    /// Extra zoom multiplier applied only to HTML email bodies in Blitz
    /// (`0.5..=2.5`, default `1.0`, multiplied with app zoom).
    pub html_zoom: f32,
    /// Optional UI font family override from `[display] font-family`.
    pub font_family: Option<String>,
    /// Default body view from `[display] body`.
    pub body: BodyPref,
    /// Allow remote images by default from `[display] allow-remote-images`.
    pub allow_remote_images: bool,
    /// Thread-list row height in base pixels (`20..=64`, default `34`).
    pub row_height_px: u32,
    /// Draw thin dividers between thread-list rows (default `true`).
    pub row_separators: bool,
    /// Expanded saved-searches sidebar width in base pixels (`140..=480`, default `220`).
    pub sidebar_width_px: u32,
    /// Start with the saved-searches sidebar collapsed to a narrow icon rail.
    pub sidebar_collapsed: bool,
    /// Thread-list Date column width in base pixels (`64..=200`, default `88`).
    pub date_width_px: u32,
    /// Thread-list Authors (+ count pill) column width in base pixels (`120..=560`, default `280`).
    pub authors_width_px: u32,
    /// Show the selected thread in a preview pane beside the list (`[display] preview-pane`).
    pub preview_pane: bool,
    /// Width of the thread list when the preview pane shows, in base pixels
    /// (`[display] preview-list-width`, `280..=1200`, default `440`).
    pub preview_list_width_px: u32,
    /// Lines per thread-list row while the preview pane shows (`[display] preview-row-lines`, 2 or 3).
    pub preview_row_lines: u32,
    /// Padding of those rows (`[display] preview-row-spacing`).
    pub preview_row_spacing: RowSpacing,
    /// Seconds a thread shows in the preview before it is marked read
    /// (`[display] preview-read-delay`, default 2; negative: only on entering the preview).
    pub preview_read_delay: f32,
    /// Dates younger than this many hours show as "5m ago" / "3h ago"
    /// (`[display] relative-hours`, `0..=168`, default 12, 0 disables).
    pub relative_hours: u32,
    /// Clock for times of day (`[display] time-format = "24h" | "12h" | "locale"`).
    pub time_format: TimeFormat,
    /// Mouse-wheel speed in the message view and thread list (`[display] scroll-speed`,
    /// `0.25..=5.0`, default 1.0 = WebKitGTK's step).
    pub scroll_speed: f32,
    /// Ease wheel and key scrolling over a few frames (`[display] smooth-scroll`).
    pub smooth_scroll: bool,
    /// Performance stats in the status bars (`[display] show-perf`, toggled with `P`).
    pub show_perf: bool,
    /// Tags hidden from pill strips (defaults to `DEFAULT_HIDDEN_TAGS`; `[]` shows all).
    pub hidden_tags: HashSet<String>,
    /// Fixed-width status icon slots before tags (`[display] status-icons`).
    /// Each slot is a priority-ordered list of tag names (`"a|b"`).
    pub status_icons: Vec<Vec<String>>,
    /// Status icon coloring mode (`[display] icon-colors = "tag" | "none"`).
    pub icon_colors: IconColors,
    /// Thread-list status icon placement (`[display] status-icons-position`).
    pub status_icons_position: StatusIconsPosition,
    pub date_position: DatePosition,
    pub recipient_form: RecipientForm,
    /// Thumbnails of image attachments above their chips (`[display] attachment-thumbnails`).
    pub attachment_thumbnails: bool,
    /// Per-tag color overrides from `[tag-colors]`.
    pub tag_colors: BTreeMap<String, TagColor>,
    /// Per-tag canonical Lucide icon overrides from `[tag-icons]`.
    pub tag_icons: BTreeMap<String, &'static str>,
    /// Default directory for saving attachments (`[attachments] save-dir`, default `~/Downloads`).
    pub save_dir: Option<String>,
    /// Interval in seconds to poll notmuch for external changes (`[database] poll-seconds`; `0` disables).
    pub poll_seconds: u32,
    /// Compose / reply / forward / draft / signature / external editor settings (`[compose]`).
    pub compose: ComposeConfig,
    /// Keybinding overrides: `scope ("global"|"list"|"thread"|"sidebar"|"compose") -> action -> keys`.
    pub keys: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    /// `[crypto] auto-decrypt`: decrypt encrypted mail on opening, without
    /// waiting for the Decrypt button (GnuPG may ask for the passphrase).
    pub auto_decrypt: bool,
    /// `[[part-filter]]`: commands showing message parts as text.
    pub part_filters: Vec<crate::filters::PartFilter>,
    /// Non-fatal validation warnings for individual entries.
    pub errors: Vec<String>,
}

impl Global for AppConfig {}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            path: default_config_path(),
            searches: Vec::new(),
            theme: ThemePref::Auto,
            user_themes: Vec::new(),
            zoom: None,
            html_zoom: 1.0,
            font_family: None,
            body: BodyPref::Html,
            allow_remote_images: false,
            row_height_px: 34,
            row_separators: true,
            sidebar_width_px: DEFAULT_SIDEBAR_WIDTH_PX,
            sidebar_collapsed: false,
            date_width_px: DEFAULT_DATE_WIDTH_PX,
            authors_width_px: DEFAULT_AUTHORS_WIDTH_PX,
            preview_pane: false,
            preview_list_width_px: DEFAULT_PREVIEW_LIST_WIDTH_PX,
            preview_row_lines: 3,
            preview_row_spacing: RowSpacing::Normal,
            preview_read_delay: 2.0,
            relative_hours: DEFAULT_RELATIVE_HOURS,
            time_format: TimeFormat::Locale,
            scroll_speed: 1.0,
            smooth_scroll: true,
            show_perf: false,
            hidden_tags: DEFAULT_HIDDEN_TAGS
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            status_icons: DEFAULT_STATUS_ICONS
                .iter()
                .map(|s| parse_status_slot(s))
                .collect(),
            icon_colors: IconColors::Tag,
            status_icons_position: StatusIconsPosition::BeforeTags,
            date_position: DatePosition::Start,
            recipient_form: RecipientForm::Name,
            attachment_thumbnails: true,
            tag_colors: BTreeMap::new(),
            tag_icons: BTreeMap::new(),
            save_dir: None,
            poll_seconds: DEFAULT_POLL_SECONDS,
            compose: ComposeConfig::default(),
            keys: BTreeMap::new(),
            part_filters: Vec::new(),
            auto_decrypt: false,
            errors: Vec::new(),
        }
    }
}

impl AppConfig {
    /// Read the global `AppConfig`, or panic if not initialized.
    pub fn global(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    /// Saved searches if configured, otherwise the 4 built-in quick presets.
    pub fn effective_searches(&self) -> Vec<SavedSearch> {
        if !self.searches.is_empty() {
            return self.searches.clone();
        }
        vec![
            SavedSearch {
                name: "Inbox".to_string(),
                query: "tag:inbox".to_string(),
                icon: Some("inbox".to_string()),
                group: None,
                key: None,
            },
            SavedSearch {
                name: "Unread".to_string(),
                query: "tag:unread".to_string(),
                icon: Some("mail".to_string()),
                group: None,
                key: None,
            },
            SavedSearch {
                name: "Flagged".to_string(),
                query: "tag:flagged".to_string(),
                icon: Some("star".to_string()),
                group: None,
                key: None,
            },
            SavedSearch {
                name: "All Mail".to_string(),
                query: "*".to_string(),
                icon: Some("mails".to_string()),
                group: None,
                key: None,
            },
        ]
    }

    /// Initial query when `-q` was not explicitly provided on the CLI.
    pub fn default_startup_query(&self) -> String {
        self.searches
            .first()
            .map(|s| s.query.clone())
            .unwrap_or_else(|| "tag:inbox".to_string())
    }

    /// Whether `tag` stays out of tag pill strips: listed in `hidden-tags`,
    /// or shown by a `status-icons` slot already.
    pub fn is_tag_hidden(&self, tag: &str) -> bool {
        self.hidden_tags.contains(tag) || self.status_icons.iter().flatten().any(|t| t == tag)
    }

    /// The icon `tag` shows as in tag pill strips instead of a pill: its own
    /// `[tag-icons]` entry (built-in defaults only feed status slots).
    pub fn pill_icon(&self, tag: &str) -> Option<&'static str> {
        self.tag_icons.get(tag).copied()
    }

    /// Resolve pill `(background, foreground)` colors for `tag`.
    ///
    /// Order of precedence:
    /// 1. Explicit `[tag-colors]` override (exact hex or custom hue)
    /// 2. Deterministic hue hashed from `tag`'s name (FNV-1a 32-bit, identical
    ///    across sessions and restarts, rendered in perceptually uniform OKLCH).
    pub fn tag_pill_colors(&self, tag: &str, dark: bool) -> (Hsla, Hsla) {
        match self.tag_colors.get(tag) {
            Some(TagColor::Exact { bg_rgb, dark_text }) => {
                let bg: Hsla = rgba((*bg_rgb << 8) | 0xff).into();
                let fg: Hsla = if *dark_text {
                    rgba(0x111827ff).into()
                } else {
                    rgba(0xf9fafbff).into()
                };
                (bg, fg)
            }
            Some(TagColor::Hue(deg)) => hue_pill_colors(*deg, dark),
            None => hue_pill_colors(tag_hue(tag), dark),
        }
    }

    /// Resolve the canonical Lucide icon name for `tag` (`[tag-icons]` override,
    /// then built-in defaults, then `"tag"` fallback).
    pub fn tag_icon(&self, tag: &str) -> &'static str {
        self.tag_icons
            .get(tag)
            .copied()
            .or_else(|| icons::default_tag_icon(tag))
            .unwrap_or("tag")
    }

    /// Resolve the foreground color for a status icon of `tag` (matching
    /// `notmuch-tauri`'s `tagIconColor`: mid-lightness OKLCH in both themes, or
    /// the exact `[tag-colors]` hex, or `muted_fg` when `icon-colors = "none"`).
    pub fn tag_icon_color(&self, tag: &str, muted_fg: Hsla) -> Hsla {
        if self.icon_colors == IconColors::None {
            return muted_fg;
        }
        match self.tag_colors.get(tag) {
            Some(TagColor::Exact { bg_rgb, .. }) => rgba((*bg_rgb << 8) | 0xff).into(),
            Some(TagColor::Hue(deg)) => oklch_to_hsla(0.64, 0.14, deg.rem_euclid(360.0)),
            None => oklch_to_hsla(0.64, 0.14, tag_hue(tag)),
        }
    }

    /// Evaluate every configured `[display] status-icons` slot against `tags`.
    /// Each slot yields `Some((matched_tag, lucide_icon_name))` for the first
    /// tag present, or `None` if empty (preserving fixed column width).
    pub fn resolve_status_slots<'a>(
        &'a self,
        tags: &[String],
    ) -> Vec<Option<(&'a str, &'static str)>> {
        self.status_icons
            .iter()
            .map(|slot| {
                slot.iter()
                    .find(|candidate| tags.iter().any(|t| t == *candidate))
                    .map(|matched| (matched.as_str(), self.tag_icon(matched)))
            })
            .collect()
    }
}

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

#[cfg(test)]
mod tests;
