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
use anyhow::{Context as _, Result, anyhow};
use gpui_kit::*;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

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

fn parse_status_slot(raw: &str) -> Vec<String> {
    raw.split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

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

/// Deterministic hue in `0..360` hashed from `tag`'s name via FNV-1a 32-bit
/// over UTF-16 code units (matches `notmuch-tauri`'s `tagHue` exactly, stable
/// across sessions, platforms, and Rust versions).
pub fn tag_hue(tag: &str) -> f32 {
    let mut h: u32 = 0x811c_9dc5;
    for unit in tag.encode_utf16() {
        h ^= unit as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    (h % 360) as f32
}

/// Perceptually uniform OKLCH pill colors `(bg, fg)` for `hue_deg`, tuned to
/// match `notmuch-tauri` in both light and dark themes.
pub fn hue_pill_colors(hue_deg: f32, dark: bool) -> (Hsla, Hsla) {
    let hue = hue_deg.rem_euclid(360.0);
    if dark {
        (
            oklch_to_hsla(0.33, 0.06, hue),
            oklch_to_hsla(0.86, 0.09, hue),
        )
    } else {
        (
            oklch_to_hsla(0.93, 0.045, hue),
            oklch_to_hsla(0.42, 0.12, hue),
        )
    }
}

/// Convert OKLCH `(l, c, h_deg)` into GPUI's `Hsla` via Oklab → linear sRGB → sRGB.
fn oklch_to_hsla(l: f32, c: f32, h_deg: f32) -> Hsla {
    let rad = h_deg.to_radians();
    let a = c * rad.cos();
    let b = c * rad.sin();

    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;

    let l3 = l_ * l_ * l_;
    let m3 = m_ * m_ * m_;
    let s3 = s_ * s_ * s_;

    let r_lin = 4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3;
    let g_lin = -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_38 * s3;
    let b_lin = -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3;

    let to_srgb = |x: f32| -> f32 {
        let x = x.clamp(0.0, 1.0);
        if x <= 0.003_130_8 {
            12.92 * x
        } else {
            1.055 * x.powf(1.0 / 2.4) - 0.055
        }
    };

    Rgba {
        r: to_srgb(r_lin),
        g: to_srgb(g_lin),
        b: to_srgb(b_lin),
        a: 1.0,
    }
    .into()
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

fn parse_compose(val: &toml::Value, cfg: &mut AppConfig) {
    let Some(t) = val.as_table() else {
        cfg.errors
            .push("`[compose]` must be a TOML table".to_string());
        return;
    };

    let mut sig_inline: Option<String> = None;
    let mut sig_file: Option<String> = None;

    for (key, v) in t {
        match key.as_str() {
            "sendmail" => match v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                Some(s) => cfg.compose.sendmail = Some(s.to_string()),
                None => cfg
                    .errors
                    .push("`[compose] sendmail` must be a non-empty command string".to_string()),
            },
            "sent-folder" => match v.as_str() {
                Some(s) => {
                    let s = s.trim();
                    cfg.compose.sent_folder = if s.is_empty() {
                        None
                    } else {
                        Some(s.to_string())
                    };
                }
                None => cfg
                    .errors
                    .push("`[compose] sent-folder` must be a folder path string".to_string()),
            },
            "sent-folders" => parse_addr_map(
                v,
                "[compose.sent-folders]",
                &mut cfg.compose.sent_folders,
                &mut cfg.errors,
            ),
            "drafts-folder" => match v.as_str() {
                Some(s) => {
                    let s = s.trim();
                    cfg.compose.drafts_folder = if s.is_empty() {
                        None
                    } else {
                        Some(s.to_string())
                    };
                }
                None => cfg
                    .errors
                    .push("`[compose] drafts-folder` must be a folder path string".to_string()),
            },
            "drafts-folders" => parse_addr_map(
                v,
                "[compose.drafts-folders]",
                &mut cfg.compose.drafts_folders,
                &mut cfg.errors,
            ),
            "signature" => match v.as_str() {
                Some(s) => sig_inline = Some(s.to_string()),
                None => cfg
                    .errors
                    .push("`[compose] signature` must be a string".to_string()),
            },
            "signature-file" => match v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                Some(s) => sig_file = Some(s.to_string()),
                None => cfg
                    .errors
                    .push("`[compose] signature-file` must be a file path string".to_string()),
            },
            "signatures" => parse_addr_map(
                v,
                "[compose.signatures]",
                &mut cfg.compose.signatures,
                &mut cfg.errors,
            ),
            "signature-on" => match v.as_bool() {
                Some(b) => cfg.compose.signature_on = b,
                None => cfg
                    .errors
                    .push("`[compose] signature-on` must be a boolean".to_string()),
            },
            "editor" => match v.as_str().map(str::trim) {
                Some("") => cfg.compose.editor = None,
                Some(s) => cfg.compose.editor = Some(s.to_string()),
                None => cfg
                    .errors
                    .push("`[compose] editor` must be a command string".to_string()),
            },
            other => cfg.errors.push(format!("Unknown key `[compose] {other}`")),
        }
    }

    if let Some(inline) = sig_inline {
        if sig_file.is_some() {
            cfg.errors.push(
                "`[compose]` has both `signature` and `signature-file`; using `signature`"
                    .to_string(),
            );
        }
        cfg.compose.signature = Some(inline);
    } else if let Some(path_str) = sig_file {
        let path = expand_tilde_path(&path_str);
        match std::fs::read_to_string(&path) {
            Ok(text) => cfg.compose.signature = Some(text),
            Err(err) => cfg.errors.push(format!(
                "`[compose] signature-file` ({}): {err}",
                path.display()
            )),
        }
    }
}

fn parse_addr_map(
    val: &toml::Value,
    label: &str,
    out: &mut BTreeMap<String, String>,
    errors: &mut Vec<String>,
) {
    let Some(t) = val.as_table() else {
        errors.push(format!("`{label}` must be a TOML table"));
        return;
    };
    for (addr, v) in t {
        match v.as_str() {
            Some(s) => {
                out.insert(addr.trim().to_ascii_lowercase(), s.to_string());
            }
            None => errors.push(format!("`{label} {addr}` must be a string")),
        }
    }
}

fn parse_crypto(val: &toml::Value, cfg: &mut AppConfig) {
    let Some(t) = val.as_table() else {
        cfg.errors
            .push("`[crypto]` must be a TOML table".to_string());
        return;
    };
    for (key, v) in t {
        match key.as_str() {
            "auto-decrypt" => match v.as_bool() {
                Some(b) => cfg.auto_decrypt = b,
                None => cfg
                    .errors
                    .push("`[crypto] auto-decrypt` must be true or false".to_string()),
            },
            other => cfg.errors.push(format!("Unknown key `[crypto] {other}`")),
        }
    }
}

fn parse_database(val: &toml::Value, cfg: &mut AppConfig) {
    let Some(t) = val.as_table() else {
        cfg.errors
            .push("`[database]` must be a TOML table".to_string());
        return;
    };
    for (key, v) in t {
        match key.as_str() {
            "poll-seconds" => match v.as_integer() {
                Some(n) if n == 0 || (5..=3600).contains(&n) => cfg.poll_seconds = n as u32,
                _ => cfg.errors.push(
                    "`[database] poll-seconds` must be 0 (off) or between 5 and 3600".to_string(),
                ),
            },
            other => cfg.errors.push(format!("Unknown key `[database] {other}`")),
        }
    }
}

fn parse_attachments(val: &toml::Value, cfg: &mut AppConfig) {
    let Some(t) = val.as_table() else {
        cfg.errors
            .push("`[attachments]` must be a TOML table".to_string());
        return;
    };
    for (key, v) in t {
        match key.as_str() {
            "save-dir" => match v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                Some(s) => cfg.save_dir = Some(s.to_string()),
                None => cfg
                    .errors
                    .push("`[attachments] save-dir` must be a folder path string".to_string()),
            },
            other => cfg
                .errors
                .push(format!("Unknown key `[attachments] {other}`")),
        }
    }
}

fn parse_searches(val: &toml::Value, cfg: &mut AppConfig) {
    let Some(arr) = val.as_array() else {
        cfg.errors
            .push("`searches` must be an array of `[[searches]]` tables".to_string());
        return;
    };
    for (ix, item) in arr.iter().enumerate() {
        let Some(t) = item.as_table() else {
            cfg.errors.push(format!("`searches[{ix}]` must be a table"));
            continue;
        };
        let query = t
            .get("query")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(query) = query else {
            cfg.errors
                .push(format!("`searches[{ix}]` is missing a non-empty `query`"));
            continue;
        };
        let name = t
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(query);
        let icon = match t.get("icon") {
            None => None,
            Some(v) => match v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                Some(raw) => match icons::resolve_icon_name(raw) {
                    Some(canonical) => Some(canonical.to_string()),
                    None => {
                        cfg.errors.push(format!(
                            "`searches[{ix}].icon` unknown icon `{raw}` (using default)"
                        ));
                        None
                    }
                },
                None => None,
            },
        };
        let group = t
            .get("group")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let key = t
            .get("key")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        cfg.searches.push(SavedSearch {
            name: name.to_string(),
            query: query.to_string(),
            icon,
            group,
            key,
        });
    }
}

fn parse_display(val: &toml::Value, cfg: &mut AppConfig) {
    let Some(t) = val.as_table() else {
        cfg.errors
            .push("`[display]` must be a TOML table".to_string());
        return;
    };

    for (key, v) in t {
        match key.as_str() {
            "theme" => match v.as_str().and_then(|n| ThemePref::from_name(n, &cfg.user_themes)) {
                Some(pref) => cfg.theme = pref,
                _ => cfg.errors.push(format!(
                    "`[display] theme` must be \"auto\", \"light\", \"dark\" or one of: {}",
                    crate::themes::names()
                        .into_iter()
                        .chain(cfg.user_themes.iter().map(|p| p.name.as_ref()))
                        .collect::<Vec<_>>()
                        .join(", ")
                )),
            },
            "zoom" => {
                let num = v
                    .as_float()
                    .or_else(|| v.as_integer().map(|i| i as f64));
                match num {
                    Some(f) if f.is_finite() && (0.6..=2.5).contains(&f) => {
                        cfg.zoom = Some(f as f32);
                    }
                    _ => cfg.errors.push(
                        "`[display] zoom` must be a number between 0.6 and 2.5".to_string(),
                    ),
                }
            }
            "html-zoom" => {
                let num = v
                    .as_float()
                    .or_else(|| v.as_integer().map(|i| i as f64));
                match num {
                    Some(f) if f.is_finite() && (0.5..=2.5).contains(&f) => {
                        cfg.html_zoom = f as f32;
                    }
                    _ => cfg.errors.push(
                        "`[display] html-zoom` must be a number between 0.5 and 2.5".to_string(),
                    ),
                }
            }
            "font-family" => match v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                Some(s) => cfg.font_family = Some(s.to_string()),
                None => cfg.errors.push(
                    "`[display] font-family` must be a non-empty string".to_string(),
                ),
            },
            "body" => match v.as_str().map(|s| s.trim().to_ascii_lowercase()).as_deref() {
                Some("html" | "blitz") => cfg.body = BodyPref::Html,
                Some("text" | "plain" | "textview") => cfg.body = BodyPref::Text,
                _ => cfg.errors.push(
                    "`[display] body` must be \"html\" or \"text\"".to_string(),
                ),
            },
            "allow-remote-images" => match v.as_bool() {
                Some(b) => cfg.allow_remote_images = b,
                None => cfg.errors.push(
                    "`[display] allow-remote-images` must be a boolean".to_string(),
                ),
            },
            "line-spacing" => {
                if let Some(s) = v.as_str() {
                    match s.trim().to_ascii_lowercase().as_str() {
                        "compact" => cfg.row_height_px = 26,
                        "normal" => cfg.row_height_px = 34,
                        "comfortable" => cfg.row_height_px = 40,
                        "relaxed" => cfg.row_height_px = 46,
                        other => cfg.errors.push(format!(
                            "`[display] line-spacing` unknown preset `{other}` (use compact/normal/comfortable/relaxed or 20..64)"
                        )),
                    }
                } else if let Some(n) = v.as_integer() {
                    if (20..=64).contains(&n) {
                        cfg.row_height_px = n as u32;
                    } else {
                        cfg.errors.push(
                            "`[display] line-spacing` pixel height must be between 20 and 64"
                                .to_string(),
                        );
                    }
                } else {
                    cfg.errors.push(
                        "`[display] line-spacing` must be a preset string or pixel integer (20..64)"
                            .to_string(),
                    );
                }
            }
            "row-separators" => match v.as_bool() {
                Some(b) => cfg.row_separators = b,
                None => cfg.errors.push(
                    "`[display] row-separators` must be a boolean".to_string(),
                ),
            },
            "sidebar-width" => match v.as_integer() {
                Some(n) if (140..=480).contains(&n) => cfg.sidebar_width_px = n as u32,
                _ => cfg.errors.push(
                    "`[display] sidebar-width` must be an integer between 140 and 480".to_string(),
                ),
            },
            "sidebar-collapsed" => match v.as_bool() {
                Some(b) => cfg.sidebar_collapsed = b,
                None => cfg.errors.push(
                    "`[display] sidebar-collapsed` must be a boolean".to_string(),
                ),
            },
            "date-width" => match v.as_integer() {
                Some(n) if (48..=200).contains(&n) => cfg.date_width_px = n as u32,
                _ => cfg.errors.push(
                    "`[display] date-width` must be an integer between 48 and 200".to_string(),
                ),
            },
            "smooth-scroll" => match v.as_bool() {
                Some(b) => cfg.smooth_scroll = b,
                None => cfg.errors.push("`[display] smooth-scroll` must be true or false".to_string()),
            },
            "show-perf" => match v.as_bool() {
                Some(b) => cfg.show_perf = b,
                None => cfg.errors.push("`[display] show-perf` must be true or false".to_string()),
            },
            "scroll-speed" => match v.as_float().or_else(|| v.as_integer().map(|n| n as f64)) {
                Some(f) if (0.25..=5.0).contains(&f) => cfg.scroll_speed = f as f32,
                _ => cfg.errors.push(
                    "`[display] scroll-speed` must be a number between 0.25 and 5.0".to_string(),
                ),
            },
            "relative-hours" => match v.as_integer() {
                Some(n) if (0..=168).contains(&n) => cfg.relative_hours = n as u32,
                _ => cfg.errors.push(
                    "`[display] relative-hours` must be an integer between 0 and 168 (0 disables)"
                        .to_string(),
                ),
            },
            "time-format" => match v.as_str().map(|s| s.trim().to_ascii_lowercase()).as_deref() {
                Some("24h") => cfg.time_format = TimeFormat::H24,
                Some("12h") => cfg.time_format = TimeFormat::H12,
                Some("locale") => cfg.time_format = TimeFormat::Locale,
                _ => cfg.errors.push(
                    "`[display] time-format` must be \"24h\", \"12h\" or \"locale\"".to_string(),
                ),
            },
            "authors-width" => match v.as_integer() {
                Some(n) if (120..=560).contains(&n) => cfg.authors_width_px = n as u32,
                _ => cfg.errors.push(
                    "`[display] authors-width` must be an integer between 120 and 560".to_string(),
                ),
            },
            "hidden-tags" => match v.as_array() {
                Some(arr) => {
                    cfg.hidden_tags.clear();
                    for item in arr {
                        if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                            cfg.hidden_tags.insert(s.to_string());
                        } else {
                            cfg.errors.push(
                                "`[display] hidden-tags` entries must be non-empty strings"
                                    .to_string(),
                            );
                        }
                    }
                }
                None => cfg.errors.push(
                    "`[display] hidden-tags` must be a list of tag strings".to_string(),
                ),
            },
            "status-icons" => match v.as_array() {
                Some(arr) => {
                    let mut slots = Vec::with_capacity(arr.len());
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            let parsed = parse_status_slot(s);
                            if !parsed.is_empty() {
                                slots.push(parsed);
                            }
                        } else {
                            cfg.errors.push(
                                "`[display] status-icons` entries must be strings like \"replied|passed\""
                                    .to_string(),
                            );
                        }
                    }
                    cfg.status_icons = slots;
                }
                None => cfg.errors.push(
                    "`[display] status-icons` must be a list like [\"replied|passed\", \"attachment\"]"
                        .to_string(),
                ),
            },
            "icon-colors" => match v.as_str().map(str::trim) {
                Some("tag") => cfg.icon_colors = IconColors::Tag,
                Some("none") => cfg.icon_colors = IconColors::None,
                _ => cfg.errors.push(
                    "`[display] icon-colors` must be \"tag\" or \"none\"".to_string(),
                ),
            },
            "preview-pane" => match v.as_bool() {
                Some(b) => cfg.preview_pane = b,
                None => cfg
                    .errors
                    .push("`[display] preview-pane` must be true or false".to_string()),
            },
            "preview-list-width" => match v.as_integer() {
                Some(n) if (280..=1200).contains(&n) => cfg.preview_list_width_px = n as u32,
                _ => cfg.errors.push(
                    "`[display] preview-list-width` must be an integer between 280 and 1200"
                        .to_string(),
                ),
            },
            "preview-row-lines" => match v.as_integer() {
                Some(n @ (2 | 3)) => cfg.preview_row_lines = n as u32,
                _ => cfg
                    .errors
                    .push("`[display] preview-row-lines` must be 2 or 3".to_string()),
            },
            "preview-row-spacing" => match v.as_str().map(|s| s.trim().to_ascii_lowercase()).as_deref() {
                Some("compact") => cfg.preview_row_spacing = RowSpacing::Compact,
                Some("normal") => cfg.preview_row_spacing = RowSpacing::Normal,
                Some("comfortable") => cfg.preview_row_spacing = RowSpacing::Comfortable,
                _ => cfg.errors.push(
                    "`[display] preview-row-spacing` must be \"compact\", \"normal\" or \"comfortable\""
                        .to_string(),
                ),
            },
            "preview-read-delay" => match v
                .as_float()
                .or_else(|| v.as_integer().map(|n| n as f64))
            {
                Some(f) if f.is_finite() && f <= 600.0 => cfg.preview_read_delay = f as f32,
                _ => cfg.errors.push(
                    "`[display] preview-read-delay` must be a number of seconds (negative: never)"
                        .to_string(),
                ),
            },
            "date-position" => match v.as_str().map(str::trim) {
                Some("start") => cfg.date_position = DatePosition::Start,
                Some("end") => cfg.date_position = DatePosition::End,
                _ => cfg.errors.push(
                    "`[display] date-position` must be \"start\" or \"end\"".to_string(),
                ),
            },
            "attachment-thumbnails" => match v.as_bool() {
                Some(b) => cfg.attachment_thumbnails = b,
                None => cfg
                    .errors
                    .push("`[display] attachment-thumbnails` must be true or false".to_string()),
            },
            "recipients" => match v.as_str().map(str::trim) {
                Some("name") => cfg.recipient_form = RecipientForm::Name,
                Some("full") => cfg.recipient_form = RecipientForm::Full,
                _ => cfg.errors.push(
                    "`[display] recipients` must be \"name\" or \"full\"".to_string(),
                ),
            },
            "status-icons-position" => match v.as_str().map(str::trim) {
                Some("end") => cfg.status_icons_position = StatusIconsPosition::End,
                Some("before-tags") | Some("inline") => {
                    cfg.status_icons_position = StatusIconsPosition::BeforeTags
                }
                Some("fixed") => cfg.status_icons_position = StatusIconsPosition::Fixed,
                _ => cfg.errors.push(
                    "`[display] status-icons-position` must be \"end\", \"before-tags\", or \"fixed\""
                        .to_string(),
                ),
            },
            other => {
                cfg.errors
                    .push(format!("Unknown `[display]` setting `{other}`"));
            }
        }
    }
}

fn parse_tag_colors(val: &toml::Value, cfg: &mut AppConfig) {
    let Some(t) = val.as_table() else {
        cfg.errors
            .push("`[tag-colors]` must be a TOML table".to_string());
        return;
    };

    for (tag, v) in t {
        if let Some(n) = v.as_integer().map(|i| i as f64).or_else(|| v.as_float()) {
            if n.is_finite() && (0.0..360.0).contains(&n) {
                cfg.tag_colors.insert(tag.clone(), TagColor::Hue(n as f32));
            } else {
                cfg.errors.push(format!(
                    "`[tag-colors] {tag}` hue must be in 0..360 (got {n})"
                ));
            }
        } else if let Some(s) = v.as_str() {
            match parse_hex_rgb(s) {
                Some(rgb) => {
                    cfg.tag_colors.insert(
                        tag.clone(),
                        TagColor::Exact {
                            bg_rgb: rgb,
                            dark_text: needs_dark_text(rgb),
                        },
                    );
                }
                None => cfg.errors.push(format!(
                    "`[tag-colors] {tag}` invalid hex color `{s}` (expected `#rrggbb` or `#rgb`)"
                )),
            }
        } else {
            cfg.errors.push(format!(
                "`[tag-colors] {tag}` must be a hue (0-359) or hex string (`#rrggbb`)"
            ));
        }
    }
}

/// A `status-icons` tag with no icon (none in `[tag-icons]`, none built in)
/// falls back to a generic tag icon: say which ones.
fn warn_status_tags_without_icons(cfg: &mut AppConfig) {
    let mut missing: Vec<String> = Vec::new();
    for tag in cfg.status_icons.iter().flatten() {
        if !cfg.tag_icons.contains_key(tag)
            && icons::default_tag_icon(tag).is_none()
            && !missing.contains(tag)
        {
            missing.push(tag.clone());
        }
    }
    for tag in missing {
        cfg.errors.push(format!(
            "`[display] status-icons` tag `{tag}` has no icon: set one with `[tag-icons] {tag} = \"…\"` \
             (a generic tag icon is shown meanwhile)"
        ));
    }
}

fn parse_tag_icons(val: &toml::Value, cfg: &mut AppConfig) {
    let Some(t) = val.as_table() else {
        cfg.errors
            .push("`[tag-icons]` must be a TOML table".to_string());
        return;
    };

    for (tag, v) in t {
        match v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            Some(raw) => match icons::resolve_icon_name(raw) {
                Some(canonical) => {
                    cfg.tag_icons.insert(tag.clone(), canonical);
                }
                None => cfg.errors.push(format!(
                    "`[tag-icons] {tag}` unknown icon `{raw}` (expected a Lucide or Material Symbols icon name)"
                )),
            },
            None => cfg.errors.push(format!(
                "`[tag-icons] {tag}` must be a non-empty icon name string"
            )),
        }
    }
}

fn parse_keys(val: &toml::Value, cfg: &mut AppConfig) {
    let Some(scopes) = val.as_table() else {
        cfg.errors.push("`[keys]` must be a TOML table".to_string());
        return;
    };

    for (scope, actions_val) in scopes {
        if !matches!(
            scope.as_str(),
            "global" | "list" | "thread" | "sidebar" | "compose"
        ) {
            cfg.errors.push(format!(
                "Unknown `[keys.{scope}]` scope (expected global, list, thread, sidebar, or compose)"
            ));
            continue;
        }
        let Some(actions) = actions_val.as_table() else {
            cfg.errors
                .push(format!("`[keys.{scope}]` must be a TOML table"));
            continue;
        };
        let scope_map = cfg.keys.entry(scope.clone()).or_default();
        for (action, key_val) in actions {
            if let Some(single) = key_val.as_str() {
                scope_map.insert(action.clone(), vec![single.to_string()]);
            } else if let Some(arr) = key_val.as_array() {
                let mut list = Vec::with_capacity(arr.len());
                let mut ok = true;
                for item in arr {
                    if let Some(s) = item.as_str() {
                        list.push(s.to_string());
                    } else {
                        ok = false;
                        cfg.errors.push(format!(
                            "`[keys.{scope}] {action}` entries must be key strings"
                        ));
                        break;
                    }
                }
                if ok {
                    scope_map.insert(action.clone(), list);
                }
            } else {
                cfg.errors.push(format!(
                    "`[keys.{scope}] {action}` must be a key string or list of key strings"
                ));
            }
        }
    }
}

/// Add or update a `[[searches]]` entry in the TOML config file on disk,
/// preserving comments, formatting, and all other sections via `toml_edit`.
///
/// If `old_name` is `Some`, updates that existing entry in place (renaming if
/// `entry.name` changed); otherwise appends a new entry (or updates an entry
/// with the same name). If the file had no `[[searches]]` yet and `seed` is
/// non-empty, seeds those defaults first so editing one built-in search keeps
/// the others visible.
pub fn upsert_saved_search_on_disk(
    path: &Path,
    old_name: Option<&str>,
    entry: &SavedSearch,
    seed_if_empty: &[SavedSearch],
) -> Result<()> {
    let name = entry.name.trim();
    let query = entry.query.trim();
    if name.is_empty() || query.is_empty() {
        return Err(anyhow!("Search name and query cannot be empty"));
    }
    let clean = SavedSearch {
        name: name.to_string(),
        query: query.to_string(),
        icon: entry
            .icon
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(icons::resolve_icon_name)
            .map(str::to_string),
        group: entry
            .group
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        key: entry.key.clone(),
    };

    edit_config_file(path, |doc| {
        apply_upsert_search(doc, old_name, &clean, seed_if_empty)
    })
}

/// Delete a `[[searches]]` entry by name from the TOML config file on disk,
/// preserving all comments and other sections.
pub fn delete_saved_search_on_disk(
    path: &Path,
    name: &str,
    seed_if_empty: &[SavedSearch],
) -> Result<()> {
    edit_config_file(path, |doc| {
        let arr = ensure_searches_array(doc, seed_if_empty)?;
        let before = arr.len();
        arr.retain(|t| t.get("name").and_then(|v| v.as_str()) != Some(name));
        if arr.len() == before {
            return Err(anyhow!("No saved search named `{name}`"));
        }
        Ok(())
    })
}

/// Reorder `[[searches]]` entries in `config.toml` to match `ordered_names`,
/// preserving every table's extra keys, comments, and all other config sections.
pub fn reorder_saved_searches_on_disk(
    path: &Path,
    ordered_names: &[String],
    seed_if_empty: &[SavedSearch],
) -> Result<()> {
    edit_config_file(path, |doc| {
        apply_reorder_searches(doc, ordered_names, seed_if_empty)
    })
}

/// Update an integer setting inside `[display]` in `config.toml` (creating
/// `[display]` if needed) while preserving all comments and other sections.
pub fn set_display_bool_on_disk(path: &Path, key: &str, value: bool) -> Result<()> {
    edit_config_file(path, |doc| {
        if !doc.contains_key("display") {
            doc["display"] = toml_edit::Item::Table(toml_edit::Table::new());
        }
        let table = doc["display"]
            .as_table_mut()
            .ok_or_else(|| anyhow!("`[display]` in config.toml is not a table"))?;
        table[key] = toml_edit::value(value);
        Ok(())
    })
}

/// Update a string setting inside `[display]` in `config.toml`, like
/// `set_display_bool_on_disk`.
pub fn set_display_str_on_disk(path: &Path, key: &str, value: &str) -> Result<()> {
    edit_config_file(path, |doc| {
        if !doc.contains_key("display") {
            doc["display"] = toml_edit::Item::Table(toml_edit::Table::new());
        }
        let table = doc["display"]
            .as_table_mut()
            .ok_or_else(|| anyhow!("`[display]` in config.toml is not a table"))?;
        table[key] = toml_edit::value(value);
        Ok(())
    })
}

pub fn set_display_u32_on_disk(path: &Path, key: &str, value: u32) -> Result<()> {
    edit_config_file(path, |doc| apply_set_display_u32(doc, key, value))
}

fn apply_set_display_u32(doc: &mut toml_edit::DocumentMut, key: &str, value: u32) -> Result<()> {
    if !doc.contains_key("display") {
        doc["display"] = toml_edit::Item::Table(toml_edit::Table::new());
    }
    let table = doc["display"]
        .as_table_mut()
        .ok_or_else(|| anyhow!("`[display]` in config.toml is not a table"))?;
    table[key] = toml_edit::value(value as i64);
    Ok(())
}

fn apply_reorder_searches(
    doc: &mut toml_edit::DocumentMut,
    ordered_names: &[String],
    seed_if_empty: &[SavedSearch],
) -> Result<()> {
    let arr = ensure_searches_array(doc, seed_if_empty)?;
    let mut existing: Vec<toml_edit::Table> = arr.iter().cloned().collect();
    // `toml_edit` serializes tables sorted by each table's recorded `position()`.
    // Capture the original ascending position slots so reordered tables keep
    // the `[[searches]]` section in place while emitting in the new order.
    let mut orig_positions: Vec<isize> = existing.iter().filter_map(|t| t.position()).collect();
    orig_positions.sort_unstable();
    let fallback_pos = orig_positions.last().copied();

    let mut ordered_tables: Vec<toml_edit::Table> = Vec::with_capacity(existing.len());
    for target in ordered_names {
        let Some(pos) = existing.iter().position(|t| {
            t.get("name").and_then(|v| v.as_str()).map(str::trim) == Some(target.as_str())
        }) else {
            return Err(anyhow!("No saved search named `{target}`"));
        };
        ordered_tables.push(existing.remove(pos));
    }
    // Keep any unmatched (e.g., malformed) entries intact at the end rather than dropping them.
    ordered_tables.extend(existing);

    let mut reordered = toml_edit::ArrayOfTables::new();
    for (ix, mut table) in ordered_tables.into_iter().enumerate() {
        if let Some(pos) = orig_positions.get(ix).copied().or(fallback_pos) {
            table.set_position(Some(pos));
        }
        reordered.push(table);
    }
    doc["searches"] = toml_edit::Item::ArrayOfTables(reordered);
    Ok(())
}

fn edit_config_file(
    path: &Path,
    edit: impl FnOnce(&mut toml_edit::DocumentMut) -> Result<()>,
) -> Result<()> {
    let existing = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("failed to read {}", path.display())),
    };
    let mut doc: toml_edit::DocumentMut = existing
        .parse()
        .with_context(|| format!("failed to parse {} for editing", path.display()))?;
    edit(&mut doc)?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    std::fs::write(path, doc.to_string())
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(())
}

fn ensure_searches_array<'a>(
    doc: &'a mut toml_edit::DocumentMut,
    seed_if_empty: &[SavedSearch],
) -> Result<&'a mut toml_edit::ArrayOfTables> {
    if !doc.contains_key("searches") {
        let mut arr = toml_edit::ArrayOfTables::new();
        for s in seed_if_empty {
            arr.push(saved_search_to_table(s));
        }
        doc["searches"] = toml_edit::Item::ArrayOfTables(arr);
    }
    doc["searches"].as_array_of_tables_mut().ok_or_else(|| {
        anyhow!("`searches` in config.toml is not an array of `[[searches]]` tables")
    })
}

fn saved_search_to_table(s: &SavedSearch) -> toml_edit::Table {
    let mut t = toml_edit::Table::new();
    t["name"] = toml_edit::value(s.name.as_str());
    t["query"] = toml_edit::value(s.query.as_str());
    if let Some(icon) = &s.icon {
        t["icon"] = toml_edit::value(icon.as_str());
    }
    if let Some(group) = &s.group {
        t["group"] = toml_edit::value(group.as_str());
    }
    if let Some(key) = &s.key {
        t["key"] = toml_edit::value(key.as_str());
    }
    t
}

fn apply_upsert_search(
    doc: &mut toml_edit::DocumentMut,
    old_name: Option<&str>,
    entry: &SavedSearch,
    seed_if_empty: &[SavedSearch],
) -> Result<()> {
    let arr = ensure_searches_array(doc, seed_if_empty)?;
    let target_name = old_name.unwrap_or(entry.name.as_str());
    let existing_ix = arr
        .iter()
        .position(|t| t.get("name").and_then(|v| v.as_str()) == Some(target_name));

    if let Some(old) = old_name
        && entry.name != old
        && arr
            .iter()
            .any(|t| t.get("name").and_then(|v| v.as_str()) == Some(entry.name.as_str()))
    {
        return Err(anyhow!(
            "A saved search named `{}` already exists",
            entry.name
        ));
    }

    match existing_ix.and_then(|i| arr.get_mut(i)) {
        Some(t) => {
            t["name"] = toml_edit::value(entry.name.as_str());
            t["query"] = toml_edit::value(entry.query.as_str());
            match &entry.icon {
                Some(icon) => t["icon"] = toml_edit::value(icon.as_str()),
                None => {
                    t.remove("icon");
                }
            }
            match &entry.group {
                Some(group) => t["group"] = toml_edit::value(group.as_str()),
                None => {
                    t.remove("group");
                }
            }
        }
        None => {
            arr.push(saved_search_to_table(entry));
        }
    }
    Ok(())
}

/// Parse `#rrggbb` or `#rgb` into `0x00RRGGBB`.
pub fn parse_hex_rgb(raw: &str) -> Option<u32> {
    let hex = raw.trim().strip_prefix('#')?;
    match hex.len() {
        6 => u32::from_str_radix(hex, 16).ok(),
        3 => {
            let v = u32::from_str_radix(hex, 16).ok()?;
            let r = (v >> 8) & 0xf;
            let g = (v >> 4) & 0xf;
            let b = v & 0xf;
            Some(((r * 17) << 16) | ((g * 17) << 8) | (b * 17))
        }
        _ => None,
    }
}

/// WCAG relative luminance check: returns `true` when dark text gives better
/// contrast against `rgb` (`0x00RRGGBB`).
fn needs_dark_text(rgb: u32) -> bool {
    let channel = |shift: u32| -> f64 {
        let c = ((rgb >> shift) & 0xff) as f64 / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    let lum = 0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0);
    lum > 0.35
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn parses_preview_pane_settings() {
        let def = AppConfig::default();
        assert!(!def.preview_pane);
        assert_eq!(def.preview_list_width_px, DEFAULT_PREVIEW_LIST_WIDTH_PX);
        assert_eq!(def.preview_row_lines, 3);
        assert_eq!(def.preview_row_spacing, RowSpacing::Normal);

        let cfg = parse_config_str(
            r#"
            [display]
            preview-pane = true
            preview-list-width = 520
            preview-row-lines = 2
            preview-row-spacing = "compact"
            preview-read-delay = -1
            "#,
            PathBuf::from("preview.toml"),
        );
        assert!(cfg.errors.is_empty(), "errors: {:?}", cfg.errors);
        assert!(cfg.preview_pane);
        assert_eq!(cfg.preview_list_width_px, 520);
        assert_eq!(cfg.preview_row_lines, 2);
        assert_eq!(cfg.preview_row_spacing, RowSpacing::Compact);
        assert_eq!(cfg.preview_read_delay, -1.0);

        let bad = parse_config_str(
            r#"
            [display]
            preview-pane = "yes"
            preview-list-width = 100
            preview-row-lines = 4
            preview-row-spacing = "airy"
            preview-read-delay = 0.5
            "#,
            PathBuf::from("preview.toml"),
        );
        assert_eq!(bad.errors.len(), 4, "errors: {:?}", bad.errors);
        assert_eq!(bad.preview_row_spacing, RowSpacing::Normal);
        assert_eq!(bad.preview_read_delay, 0.5);
        assert_eq!(bad.preview_list_width_px, DEFAULT_PREVIEW_LIST_WIDTH_PX);
    }

    #[::core::prelude::v1::test]
    fn parses_full_valid_config() {
        let toml = r##"
            [[searches]]
            name = "Inbox"
            query = "tag:inbox"
            icon = "inbox"

            [[searches]]
            query = "tag:todo"
            icon = "bug_report"
            group = "Work"

            [display]
            theme = "dark"
            zoom = 1.2
            html-zoom = 1.15
            font-family = "DejaVu Sans"
            body = "text"
            allow-remote-images = true
            line-spacing = "compact"
            row-separators = false
            sidebar-width = 240
            sidebar-collapsed = true
            hidden-tags = ["inbox", "unread"]

            [tag-colors]
            attachment = 140
            urgent = "#ef4444"
            soft = "#cfc"

            [keys.list]
            archive = "e"
            down = ["j", "ArrowDown"]
            flag = []
        "##;
        let cfg = parse_config_str(toml, PathBuf::from("test.toml"));
        assert!(cfg.errors.is_empty(), "unexpected errors: {:?}", cfg.errors);
        assert_eq!(cfg.searches.len(), 2);
        assert_eq!(cfg.searches[0].name, "Inbox");
        assert_eq!(cfg.searches[0].icon.as_deref(), Some("inbox"));
        assert_eq!(cfg.searches[1].name, "tag:todo");
        assert_eq!(cfg.searches[1].icon.as_deref(), Some("bug"));
        assert_eq!(cfg.searches[1].group.as_deref(), Some("Work"));
        assert_eq!(cfg.theme, ThemePref::Dark);
        assert_eq!(cfg.zoom, Some(1.2));
        assert!((cfg.html_zoom - 1.15).abs() < 1e-5);
        assert_eq!(cfg.font_family.as_deref(), Some("DejaVu Sans"));
        assert_eq!(cfg.body, BodyPref::Text);
        assert!(cfg.allow_remote_images);
        assert_eq!(cfg.row_height_px, 26);
        assert!(!cfg.row_separators);
        assert_eq!(cfg.sidebar_width_px, 240);
        assert!(cfg.sidebar_collapsed);
        assert!(cfg.is_tag_hidden("inbox"));
        assert!(cfg.is_tag_hidden("unread"));
        assert!(!cfg.is_tag_hidden("flagged"));
        assert_eq!(
            cfg.tag_colors.get("attachment"),
            Some(&TagColor::Hue(140.0))
        );
        assert_eq!(
            cfg.tag_colors.get("urgent"),
            Some(&TagColor::Exact {
                bg_rgb: 0xef4444,
                dark_text: false
            })
        );
        assert_eq!(
            cfg.tag_colors.get("soft"),
            Some(&TagColor::Exact {
                bg_rgb: 0xccffcc,
                dark_text: true
            })
        );
        assert_eq!(cfg.keys["list"]["archive"], vec!["e"]);
        assert_eq!(cfg.keys["list"]["down"], vec!["j", "ArrowDown"]);
        assert!(cfg.keys["list"]["flag"].is_empty());
    }

    #[::core::prelude::v1::test]
    fn collects_errors_while_keeping_valid_entries() {
        let toml = r##"
            [display]
            theme = "neon"
            zoom = 99
            line-spacing = 38
            unknown-opt = true

            [tag-colors]
            bad_hex = "#12345"
            good_hue = 200
        "##;
        let cfg = parse_config_str(toml, PathBuf::from("bad.toml"));
        assert_eq!(cfg.row_height_px, 38);
        assert_eq!(cfg.tag_colors.get("good_hue"), Some(&TagColor::Hue(200.0)));
        assert_eq!(cfg.errors.len(), 4, "errors: {:?}", cfg.errors);
    }

    #[::core::prelude::v1::test]
    fn parses_hex_colors_and_contrast() {
        assert_eq!(parse_hex_rgb("#c8e6c9"), Some(0xc8e6c9));
        assert_eq!(parse_hex_rgb("#fff"), Some(0xffffff));
        assert_eq!(parse_hex_rgb("#000"), Some(0x000000));
        assert_eq!(parse_hex_rgb("c8e6c9"), None);
        assert!(needs_dark_text(0xc8e6c9));
        assert!(!needs_dark_text(0x1e3a8a));
    }

    #[::core::prelude::v1::test]
    fn hashes_tag_hue_deterministically_and_respects_overrides() {
        // Stable FNV-1a 32-bit modulo 360 values across sessions.
        let h_inbox = tag_hue("inbox");
        let h_teams = tag_hue("teams");
        assert!((0.0..360.0).contains(&h_inbox));
        assert!((0.0..360.0).contains(&h_teams));
        assert_eq!(h_inbox, tag_hue("inbox"));
        assert_ne!(h_inbox, h_teams);

        // Overrides replace the hashed default; other tags keep their hashed color.
        let cfg = parse_config_str(
            r##"
            [tag-colors]
            teams = "#c8e6c9"
            "##,
            PathBuf::from("test.toml"),
        );
        let default_cfg = AppConfig::default();
        assert_eq!(
            cfg.tag_pill_colors("inbox", false),
            default_cfg.tag_pill_colors("inbox", false)
        );
        assert_ne!(
            cfg.tag_pill_colors("teams", false),
            default_cfg.tag_pill_colors("teams", false)
        );
    }

    #[::core::prelude::v1::test]
    fn toml_edit_preserves_comments_when_upserting_searches() {
        let initial = r##"# top comment
[display]
theme = "dark" # inline comment

[[searches]]
name = "Inbox"
query = "tag:inbox"
key = "g i"
"##;
        let mut doc: toml_edit::DocumentMut = initial.parse().unwrap();
        let edited = SavedSearch {
            name: "Inbox".to_string(),
            query: "tag:inbox and not tag:muted".to_string(),
            icon: Some("inbox".to_string()),
            group: Some("Primary".to_string()),
            key: Some("g i".to_string()),
        };
        apply_upsert_search(&mut doc, Some("Inbox"), &edited, &[]).unwrap();
        let added = SavedSearch {
            name: "Alerts".to_string(),
            query: "tag:alerts".to_string(),
            icon: Some("bell".to_string()),
            group: Some("Work".to_string()),
            key: Some("g a".to_string()),
        };
        apply_upsert_search(&mut doc, None, &added, &[]).unwrap();

        let rendered = doc.to_string();
        assert!(rendered.contains("# top comment"));
        assert!(rendered.contains("# inline comment"));
        let reparsed = parse_config_str(&rendered, PathBuf::from("edited.toml"));
        assert!(reparsed.errors.is_empty(), "errors: {:?}", reparsed.errors);
        assert_eq!(reparsed.searches.len(), 2);
        assert_eq!(reparsed.searches[0], edited);
        assert_eq!(reparsed.searches[1], added);

        // Reordering preserves comments and table contents.
        apply_reorder_searches(&mut doc, &["Alerts".to_string(), "Inbox".to_string()], &[])
            .unwrap();
        let reordered_str = doc.to_string();
        assert!(reordered_str.contains("# top comment"));
        let reparsed2 = parse_config_str(&reordered_str, PathBuf::from("reordered.toml"));
        assert_eq!(reparsed2.searches[0].name, "Alerts");
        assert_eq!(reparsed2.searches[1].name, "Inbox");
    }

    #[::core::prelude::v1::test]
    fn toml_edit_reorders_already_parsed_searches_in_place() {
        // Every `[[searches]]` table here is parsed from disk (so all have explicit
        // `toml_edit` document positions). Swapping them must actually change
        // serialized order rather than reverting to original `position()`.
        let initial = r##"[display]
theme = "dark"

[tag-colors]

[[searches]]
name = "Inbox"
query = "tag:inbox"

[[searches]]
name = "Unread"
query = "tag:unread"

[[searches]]
name = "Flagged"
query = "tag:flagged"
"##;
        let mut doc: toml_edit::DocumentMut = initial.parse().unwrap();
        apply_reorder_searches(
            &mut doc,
            &[
                "Unread".to_string(),
                "Flagged".to_string(),
                "Inbox".to_string(),
            ],
            &[],
        )
        .unwrap();
        let out = doc.to_string();
        let reparsed = parse_config_str(&out, PathBuf::from("reordered.toml"));
        let names: Vec<&str> = reparsed.searches.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["Unread", "Flagged", "Inbox"]);

        apply_set_display_u32(&mut doc, "authors-width", 360).unwrap();
        apply_set_display_u32(&mut doc, "date-width", 110).unwrap();
        let with_widths = parse_config_str(&doc.to_string(), PathBuf::from("widths.toml"));
        assert!(
            with_widths.errors.is_empty(),
            "errors: {:?}",
            with_widths.errors
        );
        assert_eq!(with_widths.authors_width_px, 360);
        assert_eq!(with_widths.date_width_px, 110);
    }

    #[::core::prelude::v1::test]
    fn theme_names_round_trip() {
        for name in ["auto", "light", "dark"]
            .into_iter()
            .chain(crate::themes::names())
        {
            assert_eq!(
                ThemePref::from_name(name, &[])
                    .as_ref()
                    .map(ThemePref::name),
                Some(name)
            );
        }
        assert_eq!(
            ThemePref::from_name("Catppuccin", &[])
                .as_ref()
                .map(ThemePref::name),
            Some("catppuccin-mocha")
        );
        assert_eq!(ThemePref::from_name("solarized", &[]), None);
    }

    #[::core::prelude::v1::test]
    fn display_theme_can_name_a_user_theme() {
        let cfg = parse_config_str(
            "[display]\ntheme = \"Mine\"\n[themes.mine]\nbase = \"tokyonight-day\"\naccent = \"#8839ef\"\n",
            PathBuf::from("t.toml"),
        );
        assert!(cfg.errors.is_empty(), "{:?}", cfg.errors);
        match &cfg.theme {
            ThemePref::Named(p) => assert_eq!(
                (p.name.as_ref(), p.dark, p.accent),
                ("mine", false, 0x8839ef)
            ),
            other => panic!("{other:?}"),
        }
        assert_eq!(cfg.user_themes.len(), 1);

        let bad = parse_config_str(
            "[display]\ntheme = \"nope\"\n[themes.mine]\nbase = \"dark\"\n",
            PathBuf::from("t.toml"),
        );
        assert_eq!(bad.theme, ThemePref::Auto);
    }

    #[::core::prelude::v1::test]
    fn named_themes_are_read_and_unknown_ones_listed() {
        let theme = |name: &str| {
            let cfg = parse_config_str(
                &format!("[display]\ntheme = \"{name}\"\n"),
                PathBuf::from("t.toml"),
            );
            (cfg.theme, cfg.errors)
        };
        match theme("Catppuccin-Latte") {
            (ThemePref::Named(p), errors) => {
                assert_eq!(p.name, "catppuccin-latte");
                assert!(errors.is_empty(), "{errors:?}");
            }
            other => panic!("{other:?}"),
        }
        let (pref, errors) = theme("solarized");
        assert_eq!(pref, ThemePref::Auto);
        assert!(errors[0].contains("tokyonight-storm"), "{}", errors[0]);
    }

    #[::core::prelude::v1::test]
    fn status_tags_without_an_icon_are_reported() {
        let cfg = parse_config_str(
            r##"
            [display]
            status-icons = ["inbox", "flagged", "todo|later", "todo"]
            [tag-icons]
            later = "clock"
            "##,
            PathBuf::from("icons.toml"),
        );
        // inbox and flagged are built in, later is set; todo is reported once.
        assert_eq!(cfg.errors.len(), 1, "errors: {:?}", cfg.errors);
        assert!(
            cfg.errors[0].contains("tag `todo` has no icon"),
            "{}",
            cfg.errors[0]
        );
        assert_eq!(cfg.tag_icon("flagged"), "star");
    }

    #[::core::prelude::v1::test]
    fn slotted_tags_lose_their_pill_and_tag_icons_replace_pills() {
        let cfg = parse_config_str(
            r##"
            [display]
            hidden-tags = []
            status-icons = ["flagged|replied", "inbox"]
            [tag-icons]
            flagged = "star"
            work = "briefcase"
            "##,
            PathBuf::from("icons.toml"),
        );
        assert!(cfg.errors.is_empty(), "errors: {:?}", cfg.errors);
        // A status slot shows them already.
        assert!(
            cfg.is_tag_hidden("flagged")
                && cfg.is_tag_hidden("replied")
                && cfg.is_tag_hidden("inbox")
        );
        // No slot: an icon in the pill strip, or the pill.
        assert!(!cfg.is_tag_hidden("work"));
        assert_eq!(cfg.pill_icon("work"), Some("briefcase"));
        assert_eq!(
            cfg.pill_icon("attachment"),
            None,
            "built-in icons don't replace pills"
        );
        assert_eq!(cfg.pill_icon("other"), None);
    }

    #[::core::prelude::v1::test]
    fn parses_tag_icons_status_slots_and_hidden_tags_defaults() {
        // Default config hides standard status/unread tags and provides 4 status slots.
        let def = AppConfig::default();
        assert!(def.is_tag_hidden("inbox"));
        assert!(def.is_tag_hidden("unread"));
        assert!(def.is_tag_hidden("attachment"));
        assert!(!def.is_tag_hidden("work"));
        assert_eq!(def.status_icons.len(), 4);
        assert_eq!(def.tag_icon("inbox"), "inbox");
        assert_eq!(def.tag_icon("attachment"), "paperclip");
        assert_eq!(def.tag_icon("signed"), "shield-check");
        assert_eq!(def.tag_icon("custom-unknown"), "tag");

        let tags = vec![
            "inbox".to_string(),
            "passed".to_string(),
            "signed".to_string(),
            "encrypted".to_string(),
        ];
        let resolved = def.resolve_status_slots(&tags);
        // Slot 0: inbox, Slot 1: replied|passed -> passed, Slot 2: attachment -> None, Slot 3: encrypted|signed -> encrypted
        assert_eq!(
            resolved,
            vec![
                Some(("inbox", "inbox")),
                Some(("passed", "forward")),
                None,
                Some(("encrypted", "lock")),
            ]
        );

        // Explicit `hidden-tags = []`, custom `status-icons`, `icon-colors = "none"`, and Material aliases in `[tag-icons]`.
        let cfg = parse_config_str(
            r##"
            [display]
            hidden-tags = []
            status-icons = ["todo", "replied|passed", "unknown-tag"]
            status-icons-position = "before-tags"
            icon-colors = "none"
            date-position = "end"
            recipients = "full"

            [tag-icons]
            todo = "check_box"
            replied = "reply"
            "##,
            PathBuf::from("icons.toml"),
        );
        // Only the tag with no icon anywhere.
        assert_eq!(cfg.errors.len(), 1, "errors: {:?}", cfg.errors);
        assert!(
            cfg.errors[0].contains("`unknown-tag` has no icon"),
            "{}",
            cfg.errors[0]
        );
        assert!(!cfg.is_tag_hidden("inbox"));
        assert!(!cfg.is_tag_hidden("unread"));
        assert_eq!(cfg.icon_colors, IconColors::None);
        assert_eq!(cfg.status_icons_position, StatusIconsPosition::BeforeTags);
        assert_eq!(cfg.date_position, DatePosition::End);
        assert_eq!(cfg.recipient_form, RecipientForm::Full);
        assert_eq!(cfg.tag_icon("todo"), "square-check");
        let muted = hsla(0.0, 0.0, 0.5, 1.0);
        assert_eq!(cfg.tag_icon_color("todo", muted), muted);

        let custom_tags = vec!["todo".to_string(), "unknown-tag".to_string()];
        assert_eq!(
            cfg.resolve_status_slots(&custom_tags),
            vec![
                Some(("todo", "square-check")),
                None,
                Some(("unknown-tag", "tag")),
            ]
        );
    }

    #[::core::prelude::v1::test]
    fn parses_compose_config_and_key_scope() {
        let cfg = parse_config_str(
            r##"
            [compose]
            sendmail = "msmtp --read-envelope-from"
            sent-folder = "Sent"
            drafts-folder = "Drafts"
            signature = "Best,\nAlex"
            signature-on = true
            editor = "kitty -- nvim %f"

            [compose.sent-folders]
            "Me@Gmail.com" = ""
            "me@work.com" = "work/Sent Items"

            [compose.drafts-folders]
            "me@work.com" = "work/Drafts"

            [compose.signatures]
            "me@work.com" = "Alex\nWork"

            [keys.compose]
            send = "C-Enter"
            "##,
            PathBuf::from("compose.toml"),
        );
        assert!(cfg.errors.is_empty(), "errors: {:?}", cfg.errors);
        assert_eq!(
            cfg.compose.sendmail.as_deref(),
            Some("msmtp --read-envelope-from")
        );
        assert_eq!(cfg.compose.sent_folder.as_deref(), Some("Sent"));
        assert_eq!(cfg.compose.drafts_folder.as_deref(), Some("Drafts"));
        assert_eq!(cfg.compose.signature.as_deref(), Some("Best,\nAlex"));
        assert!(cfg.compose.signature_on);
        assert_eq!(cfg.compose.editor.as_deref(), Some("kitty -- nvim %f"));
        assert_eq!(
            cfg.compose
                .sent_folders
                .get("me@gmail.com")
                .map(String::as_str),
            Some("")
        );
        assert_eq!(
            cfg.compose
                .sent_folders
                .get("me@work.com")
                .map(String::as_str),
            Some("work/Sent Items")
        );
        assert_eq!(
            cfg.compose
                .drafts_folders
                .get("me@work.com")
                .map(String::as_str),
            Some("work/Drafts")
        );
        assert_eq!(
            cfg.compose
                .signatures
                .get("me@work.com")
                .map(String::as_str),
            Some("Alex\nWork")
        );
        assert_eq!(
            cfg.keys.get("compose").and_then(|m| m.get("send")).cloned(),
            Some(vec!["C-Enter".to_string()])
        );
    }
}
