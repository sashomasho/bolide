//! Parsers for the config file's sections, filling in an AppConfig.

use crate::dates::TimeFormat;
use crate::icons;
use std::collections::BTreeMap;

use super::*;

pub(super) fn parse_status_slot(raw: &str) -> Vec<String> {
    raw.split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

pub(super) fn parse_compose(val: &toml::Value, cfg: &mut AppConfig) {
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

pub(super) fn parse_crypto(val: &toml::Value, cfg: &mut AppConfig) {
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

pub(super) fn parse_database(val: &toml::Value, cfg: &mut AppConfig) {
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

pub(super) fn parse_attachments(val: &toml::Value, cfg: &mut AppConfig) {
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

pub(super) fn parse_searches(val: &toml::Value, cfg: &mut AppConfig) {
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

pub(super) fn parse_display(val: &toml::Value, cfg: &mut AppConfig) {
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
            "text-font-family" => {
                match v.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    Some(s) => cfg.text_font_family = Some(s.to_string()),
                    None => cfg.errors.push(
                        "`[display] text-font-family` must be a non-empty string".to_string(),
                    ),
                }
            }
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
            "client-decorations" => match v.as_bool() {
                Some(b) => cfg.client_decorations = b,
                None => cfg
                    .errors
                    .push("`[display] client-decorations` must be true or false".to_string()),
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

pub(super) fn parse_tag_colors(val: &toml::Value, cfg: &mut AppConfig) {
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
pub(super) fn warn_status_tags_without_icons(cfg: &mut AppConfig) {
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

pub(super) fn parse_tag_icons(val: &toml::Value, cfg: &mut AppConfig) {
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

pub(super) fn parse_keys(val: &toml::Value, cfg: &mut AppConfig) {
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
