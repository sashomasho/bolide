//! Layout rescues for mail Blitz lays out differently from mail clients: tables and font fallbacks.

use blitz_dom::{LocalName, NodeId, QualName, local_name, ns};
use blitz_html::HtmlDocument;

/// Work around two `blitz-dom 0.3.0-beta.7` table-layout limitations:
///
/// 1. `collect_table_cells` ignores any child inside a `table` / `tbody` / `tr`
///    whose computed `display` is `block`/`flex`/etc. instead of wrapping it in
///    an anonymous table box (CSS Table §2.1). Email templates (Alertmanager,
///    Mailgun, responsive layouts) frequently put `display: block !important`
///    on `<td>` or `<tr>`, which caused the entire email body to disappear.
/// 2. `collect_table_cells` leaves a `<td>`/`<th>`'s fixed `height` (e.g.
///    `<td height="150">` in MailerLite/newsletter templates) as a hard grid-item
///    `size.height` instead of a minimum height (CSS 2.1 §17.5.3). When wrapped
///    text exceeds `150px`, the following table paints right over the last line.
///
/// 3. An empty cell sized by percentage padding (the "aspect ratio" spacer of
///    MJML heroes: `<td style="width:0.01%;padding-bottom:70%">` beside the cell
///    holding a `background … / cover` image) resolves the percentage against
///    its own width, not the table's, and takes a third of the row besides:
///    the hero is pushed aside and cut to a strip.
///
/// 4. A px-wide table whose first-row cells all have fixed widths adding up to
///    less keeps them as its column widths ([`table_fill_fixes`]), and a
///    table's `height` holds it like a cell's does ([`table_height_overflows`]).
///
/// It also gives font lists naming no generic family one ([`font_family_fix`]).
///
/// This pass restores `display: table-cell`/`table-row` on non-hidden dropped
/// table children, converts overflowing fixed-height table cells into
/// `min-height: <h>px !important; height: auto !important`, and gives
/// spacer cells no width and their padding in px of the table's width (kept
/// in step as that width changes: the percentage stays in a data attribute).
pub(super) fn rescue_blitz_table_layout(doc: &mut HtmlDocument) -> bool {
    let mut display_fixes: Vec<(NodeId, &'static str)> = Vec::new();
    let mut height_fixes: Vec<(NodeId, f32)> = Vec::new();
    // Spacer cells: (cell, top %, bottom %, table content width).
    let mut ratio_fixes: Vec<(NodeId, f32, f32, f32)> = Vec::new();
    // First-row cells of underfilled tables: (cell, new `width`).
    let mut width_fixes: Vec<(NodeId, f32)> = Vec::new();
    // Font lists naming no generic family: (element, list with one appended).
    let mut font_fixes: Vec<(NodeId, String)> = Vec::new();
    let mut stack = vec![doc.root_node().id];

    while let Some(node_id) = stack.pop() {
        let Some(node) = doc.get_node(node_id) else {
            continue;
        };
        let children: Vec<NodeId> = node.children.to_vec();
        let display = if node.is_element() {
            Some(doc.resolved_style_value(node_id, "display"))
        } else {
            None
        };

        if display.is_some()
            && let Some(fix) = font_family_fix(doc, node_id)
        {
            font_fixes.push((node_id, fix));
        }

        if let Some(parent_display) = display.as_deref() {
            if matches!(parent_display, "table" | "inline-table") {
                width_fixes.extend(table_fill_fixes(doc, node_id));
                if table_height_overflows(doc, node_id) {
                    height_fixes.push((node_id, node.final_layout().size.height));
                }
            }
            match parent_display {
                "table-cell" => {
                    if let Some(fix) = spacer_cell_fix(doc, node_id) {
                        ratio_fixes.push(fix);
                    }
                    let layout = node.final_layout();
                    let cell_h = layout.size.height;
                    if cell_h > 0.0 {
                        let mut content_bottom = layout.scrollable_overflow_rect.bottom();
                        for &child_id in &children {
                            if let Some(child) = doc.get_node(child_id) {
                                if !child.is_element() {
                                    continue;
                                }
                                let cl = child.final_layout();
                                content_bottom = content_bottom.max(
                                    cl.location.y
                                        + cl.size.height.max(cl.scrollable_overflow_rect.bottom()),
                                );
                            }
                        }
                        if content_bottom > cell_h + 0.5 {
                            let existing_style = node
                                .element_data()
                                .and_then(|el| el.attr(local_name!("style")))
                                .unwrap_or("");
                            if !existing_style.contains("height: auto !important") {
                                height_fixes.push((node_id, cell_h));
                            }
                        }
                    }
                }
                "table-row" => {
                    for &child_id in &children {
                        if let Some(child) = doc.get_node(child_id) {
                            if !child.is_element() {
                                continue;
                            }
                            let cd = doc.resolved_style_value(child_id, "display");
                            let pos = doc.resolved_style_value(child_id, "position");
                            if !matches!(cd.as_str(), "none" | "table-cell" | "contents" | "")
                                && !matches!(pos.as_str(), "absolute" | "fixed")
                            {
                                display_fixes.push((child_id, "table-cell"));
                            }
                        }
                    }
                }
                "table" | "inline-table" | "table-row-group" | "table-header-group"
                | "table-footer-group" => {
                    for &child_id in &children {
                        if let Some(child) = doc.get_node(child_id) {
                            let Some(el) = child.element_data() else {
                                continue;
                            };
                            let tag = &*el.name.local;
                            let target = if tag.eq_ignore_ascii_case("tr") {
                                Some("table-row")
                            } else if tag.eq_ignore_ascii_case("td")
                                || tag.eq_ignore_ascii_case("th")
                            {
                                Some("table-cell")
                            } else {
                                None
                            };
                            if let Some(target_display) = target {
                                let cd = doc.resolved_style_value(child_id, "display");
                                let pos = doc.resolved_style_value(child_id, "position");
                                if cd != "none"
                                    && cd != target_display
                                    && cd != "contents"
                                    && !cd.is_empty()
                                    && !matches!(pos.as_str(), "absolute" | "fixed")
                                {
                                    display_fixes.push((child_id, target_display));
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        stack.extend(children);
    }

    if display_fixes.is_empty()
        && height_fixes.is_empty()
        && ratio_fixes.is_empty()
        && width_fixes.is_empty()
        && font_fixes.is_empty()
    {
        return false;
    }

    let style_name = QualName::new(None, ns!(), local_name!("style"));
    let mut updates: Vec<(NodeId, String)> = display_fixes
        .into_iter()
        .filter_map(|(node_id, target_display)| {
            let existing = doc
                .get_node(node_id)
                .and_then(|n| n.element_data())
                .and_then(|el| el.attr(local_name!("style")))
                .unwrap_or("");
            let next = doc.style_attr_set_property(existing, "display", target_display, true)?;
            Some((node_id, next))
        })
        .collect();

    // Sets `props` (`!important` if flagged) in the element's style, on top of
    // any update already queued for it.
    let set_props =
        |updates: &mut Vec<(NodeId, String)>, node_id: NodeId, props: &[(&str, &str, bool)]| {
            let existing = updates
                .iter()
                .find(|(id, _)| *id == node_id)
                .map(|(_, s)| s.as_str())
                .or_else(|| {
                    doc.get_node(node_id)
                        .and_then(|n| n.element_data())
                        .and_then(|el| el.attr(local_name!("style")))
                })
                .unwrap_or("");
            let mut next = existing.to_string();
            for &(name, value, important) in props {
                let Some(s) = doc.style_attr_set_property(&next, name, value, important) else {
                    return;
                };
                next = s;
            }
            if let Some(entry) = updates.iter_mut().find(|(id, _)| *id == node_id) {
                entry.1 = next;
            } else {
                updates.push((node_id, next));
            }
        };

    for (node_id, min_h) in height_fixes {
        let min_h = format!("{}px", min_h.ceil() as u32);
        set_props(
            &mut updates,
            node_id,
            &[("min-height", &min_h, true), ("height", "auto", true)],
        );
    }
    for (node_id, width) in width_fixes {
        let width = format!("{width:.2}px");
        set_props(&mut updates, node_id, &[("width", &width, true)]);
    }
    for (node_id, families) in font_fixes {
        set_props(&mut updates, node_id, &[("font-family", &families, false)]);
    }

    let pct_name = QualName::new(None, ns!(), LocalName::from(SPACER_PCT_ATTR));
    let mut pct_attrs: Vec<(NodeId, String)> = Vec::new();
    for (node_id, top, bottom, table_w) in ratio_fixes {
        let existing = updates
            .iter()
            .find(|(id, _)| *id == node_id)
            .map(|(_, s)| s.clone())
            .or_else(|| {
                doc.get_node(node_id)
                    .and_then(|n| n.element_data())
                    .and_then(|el| el.attr(local_name!("style")))
                    .map(str::to_string)
            })
            .unwrap_or_default();
        let px = |frac: f32| format!("{}px", (frac * table_w).round() as u32);
        let Some(next) = doc
            .style_attr_set_property(&existing, "width", "0px", true)
            .and_then(|s| doc.style_attr_set_property(&s, "padding-top", &px(top), true))
            .and_then(|s| doc.style_attr_set_property(&s, "padding-bottom", &px(bottom), true))
        else {
            continue;
        };
        if let Some(entry) = updates.iter_mut().find(|(id, _)| *id == node_id) {
            entry.1 = next;
        } else {
            updates.push((node_id, next));
        }
        pct_attrs.push((node_id, format!("{top} {bottom}")));
    }

    if updates.is_empty() {
        return false;
    }

    let mut mutator = doc.mutate();
    for (node_id, value) in pct_attrs {
        mutator.set_attribute(node_id, pct_name.clone(), &value);
    }
    for (node_id, new_style) in updates {
        mutator.set_attribute(node_id, style_name.clone(), &new_style);
    }
    true
}

/// The spacer cell's original padding percentages (as fractions, `"top bottom"`),
/// kept once its style holds px.
const SPACER_PCT_ATTR: &str = "data-gpui-spacer-pct";

/// For an empty table cell sized by percentage padding: its top and bottom
/// fractions and the table's content width, unless it already has no width
/// and that padding in px.
fn spacer_cell_fix(doc: &HtmlDocument, node_id: NodeId) -> Option<(NodeId, f32, f32, f32)> {
    let node = doc.get_node(node_id)?;
    let el = node.element_data()?;
    let empty = node.children.iter().all(|&c| {
        doc.get_node(c)
            .is_some_and(|c| !c.is_element() && c.text_content().trim().is_empty())
    });
    if !empty {
        return None;
    }
    let (top, bottom) = match el.attr(LocalName::from(SPACER_PCT_ATTR)) {
        Some(saved) => {
            let mut it = saved.split(' ').map(|v| v.parse::<f32>().ok());
            (it.next()??, it.next()??)
        }
        None => {
            let styles = node.primary_styles()?;
            let pad = styles.get_padding();
            (
                pad.padding_top.0.to_percentage().map_or(0.0, |p| p.0),
                pad.padding_bottom.0.to_percentage().map_or(0.0, |p| p.0),
            )
        }
    };
    if top <= 0.0 && bottom <= 0.0 {
        return None;
    }
    // The cell's containing block: the table's content box.
    let mut up = node.parent;
    let table_w = loop {
        let id = up?;
        let n = doc.get_node(id)?;
        if matches!(
            doc.resolved_style_value(id, "display").as_str(),
            "table" | "inline-table"
        ) {
            let l = n.final_layout();
            break l.size.width - l.padding.left - l.padding.right - l.border.left - l.border.right;
        }
        up = n.parent;
    };
    if table_w <= 0.0 {
        return None;
    }
    let l = node.final_layout();
    let settled = l.size.width < 0.5
        && (l.padding.top - (top * table_w).round()).abs() < 0.5
        && (l.padding.bottom - (bottom * table_w).round()).abs() < 0.5;
    (!settled).then_some((node_id, top, bottom, table_w))
}

/// The element's computed `width` or `height` is a length (`300px`, not `50%`
/// or `auto`).
fn computed_size_is_length(doc: &HtmlDocument, node_id: NodeId, width: bool) -> bool {
    use style::values::generics::length::GenericSize;
    let Some(styles) = doc.get_node(node_id).and_then(|n| n.primary_styles()) else {
        return false;
    };
    let pos = styles.get_position();
    let size = if width { &pos.width } else { &pos.height };
    matches!(size, GenericSize::LengthPercentage(lp) if lp.0.to_length().is_some())
}

/// The table's rows, in document order (directly or in its row groups).
fn table_rows(doc: &HtmlDocument, table_id: NodeId) -> Vec<NodeId> {
    let element_children = |id: NodeId| -> Vec<NodeId> {
        doc.get_node(id)
            .map(|n| n.children.to_vec())
            .unwrap_or_default()
            .into_iter()
            .filter(|&c| doc.get_node(c).is_some_and(|c| c.is_element()))
            .collect()
    };
    let mut rows = Vec::new();
    for child in element_children(table_id) {
        match doc.resolved_style_value(child, "display").as_str() {
            "table-row" => rows.push(child),
            "table-row-group" | "table-header-group" | "table-footer-group" => rows.extend(
                element_children(child)
                    .into_iter()
                    .filter(|&r| doc.resolved_style_value(r, "display") == "table-row"),
            ),
            _ => {}
        }
    }
    rows
}

fn row_cells(doc: &HtmlDocument, row_id: NodeId) -> Vec<NodeId> {
    doc.get_node(row_id)
        .map(|n| n.children.to_vec())
        .unwrap_or_default()
        .into_iter()
        .filter(|&c| {
            doc.get_node(c).is_some_and(|c| c.is_element())
                && doc.resolved_style_value(c, "display") == "table-cell"
        })
        .collect()
}

/// Blitz makes each first-row cell's fixed `width` a fixed-size column, so a
/// px-wide table whose first-row cells are all narrower than it leaves the rest
/// empty, where browsers spread the extra width over the columns in proportion
/// (CSS 2.1 §17.5.2.2). Outlook's templates hit it: a 305px one-column table
/// whose first cell holds a `width: 36px` badge wraps every paragraph below it
/// at 36px. The first-row cells' widths that fill the table, if it is short.
fn table_fill_fixes(doc: &HtmlDocument, table_id: NodeId) -> Vec<(NodeId, f32)> {
    if !computed_size_is_length(doc, table_id, true) {
        // A percentage table changes width with the pane: px cells would go stale.
        return Vec::new();
    }
    let Some(table) = doc.get_node(table_id) else {
        return Vec::new();
    };
    // `<col>` widths take precedence over cells'; leave those tables be.
    let has_cols = table.children.iter().any(|&c| {
        matches!(
            doc.resolved_style_value(c, "display").as_str(),
            "table-column" | "table-column-group"
        )
    });
    let Some(&first_row) = table_rows(doc, table_id).first() else {
        return Vec::new();
    };
    let cells = row_cells(doc, first_row);
    let spans = cells.iter().any(|&c| {
        doc.get_node(c)
            .and_then(|n| n.attr(local_name!("colspan")))
            .and_then(|v| v.parse::<u32>().ok())
            .is_some_and(|n| n > 1)
    });
    if has_cols || spans || cells.is_empty() {
        return Vec::new();
    }

    let tl = table.final_layout();
    let layouts: Vec<_> = cells
        .iter()
        .filter_map(|&c| doc.get_node(c).map(|n| *n.final_layout()))
        .collect();
    let (first, last) = (layouts[0], layouts[layouts.len() - 1]);
    // Border spacing (or collapsed border) before the first column, as much
    // as after the last.
    let leading = first.location.x - tl.padding.left - tl.border.left;
    let inner =
        tl.size.width - tl.padding.left - tl.padding.right - tl.border.left - tl.border.right;
    let used = last.location.x + last.size.width - first.location.x;
    let gap = inner - 2.0 * leading - used;
    if gap <= 0.5 {
        return Vec::new();
    }
    let total: f32 = layouts.iter().map(|l| l.size.width).sum();
    cells
        .iter()
        .zip(&layouts)
        .map(|(&cell, l)| {
            let share = if total > 0.0 {
                gap * l.size.width / total
            } else {
                gap / layouts.len() as f32
            };
            let border_box = doc.resolved_style_value(cell, "box-sizing") == "border-box";
            let width = if border_box {
                l.size.width
            } else {
                l.size.width - l.padding.left - l.padding.right - l.border.left - l.border.right
            };
            (cell, width + share)
        })
        .collect()
}

/// A table's `height` is a minimum (CSS 2.1 §17.5.3), but Blitz holds the table
/// to it and lets taller rows run out over what follows.
fn table_height_overflows(doc: &HtmlDocument, table_id: NodeId) -> bool {
    if !computed_size_is_length(doc, table_id, false) {
        return false;
    }
    let Some(table) = doc.get_node(table_id) else {
        return false;
    };
    let h = table.final_layout().size.height;
    let bottom = table_rows(doc, table_id)
        .into_iter()
        .flat_map(|r| row_cells(doc, r))
        .filter_map(|c| doc.get_node(c))
        .map(|c| c.final_layout().location.y + c.final_layout().size.height)
        .fold(0.0f32, f32::max);
    bottom > h + 0.5
}

/// Fonts that stand for serif or monospace in a list naming no generic family
/// (see [`font_family_fix`]); any other stands for sans-serif.
const SERIF_FAMILIES: &[&str] = &[
    "times",
    "times new roman",
    "georgia",
    "cambria",
    "garamond",
    "book antiqua",
    "palatino",
    "palatino linotype",
    "baskerville",
    "constantia",
    "century schoolbook",
];

const MONOSPACE_FAMILIES: &[&str] = &[
    "courier",
    "courier new",
    "consolas",
    "lucida console",
    "monaco",
    "menlo",
    "andale mono",
];

/// The generic families Blitz's style engine knows. It reads the others
/// CSS has (`system-ui`, `emoji`, `math`, `ui-serif` …) as font names, so a
/// list ending in one still needs a generic family.
const GENERIC_FAMILIES: &[&str] = &["serif", "sans-serif", "monospace", "cursive", "fantasy"];

/// Mail names fonts without a generic fallback (`font-family: Verdana`). When
/// none is installed Blitz uses its default font, serif, where mail clients
/// (through fontconfig's aliases) show Verdana, Calibri or Aptos as sans-serif.
/// The element's family list with the generic family it stands for appended,
/// for an element that declares (doesn't inherit) a list naming none.
fn font_family_fix(doc: &HtmlDocument, node_id: NodeId) -> Option<String> {
    let families = doc.resolved_style_value(node_id, "font-family");
    let names: Vec<&str> = families.split(',').map(str::trim).collect();
    if families.is_empty()
        || names.iter().any(|n| {
            !n.starts_with('"') && GENERIC_FAMILIES.contains(&n.to_ascii_lowercase().as_str())
        })
    {
        return None;
    }
    let parent = doc.get_node(node_id)?.parent?;
    if doc.get_node(parent).is_some_and(|p| p.is_element())
        && doc.resolved_style_value(parent, "font-family") == families
    {
        return None;
    }
    let generic = names
        .iter()
        .map(|n| n.trim_matches(['"', '\'']).to_ascii_lowercase())
        .find_map(|n| {
            if SERIF_FAMILIES.contains(&n.as_str()) {
                Some("serif")
            } else if MONOSPACE_FAMILIES.contains(&n.as_str()) {
                Some("monospace")
            } else {
                None
            }
        })
        .unwrap_or("sans-serif");
    Some(format!("{families}, {generic}"))
}
