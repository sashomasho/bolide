//! Editing the config file in place (keeping comments): saved searches and display settings.

use crate::icons;
use anyhow::{Result, anyhow};
use std::path::Path;

use super::*;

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

pub(super) fn apply_set_display_u32(
    doc: &mut toml_edit::DocumentMut,
    key: &str,
    value: u32,
) -> Result<()> {
    if !doc.contains_key("display") {
        doc["display"] = toml_edit::Item::Table(toml_edit::Table::new());
    }
    let table = doc["display"]
        .as_table_mut()
        .ok_or_else(|| anyhow!("`[display]` in config.toml is not a table"))?;
    table[key] = toml_edit::value(value as i64);
    Ok(())
}

pub(super) fn apply_reorder_searches(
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

pub(super) fn apply_upsert_search(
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
