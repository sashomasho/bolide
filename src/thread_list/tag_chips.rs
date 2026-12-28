//! Tag chips, status icons, and fitting tags into the room a row leaves (shared with the thread view).

use crate::config::AppConfig;
use crate::icons::{lucide_icon, tag_icon_tooltip};
use gpui_kit::component::{ActiveTheme, tooltip::Tooltip};

use super::*;

pub(crate) fn tag_colors(tag: &str, dark: bool, cfg: &AppConfig) -> (Hsla, Hsla) {
    cfg.tag_pill_colors(tag, dark)
}

/// A tag in a pill strip: its `[tag-icons]` icon (in the tag's color, the
/// name on hover) when it has one, else a pill with its name.
pub(crate) fn render_tag_chip(
    id_prefix: &str,
    item_ix: usize,
    tag: &str,
    cfg: &AppConfig,
    dark: bool,
    muted_fg: Hsla,
) -> AnyElement {
    if let Some(icon_name) = cfg.pill_icon(tag) {
        let tip = tag_icon_tooltip(tag).to_string();
        return div()
            .id(SharedString::from(format!("{id_prefix}-{item_ix}-{tag}")))
            .w_4()
            .h_4()
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
            .child(
                lucide_icon(icon_name)
                    .size_3p5()
                    .text_color(cfg.tag_icon_color(tag, muted_fg)),
            )
            .into_any_element();
    }
    let (pill_bg, pill_fg) = tag_colors(tag, dark, cfg);
    div()
        .px_1p5()
        .py_0p5()
        .rounded_sm()
        .bg(pill_bg)
        .text_color(pill_fg)
        .text_xs()
        .font_weight(FontWeight::NORMAL)
        .child(tag.to_string())
        .into_any_element()
}

/// How many tags a row may show: a fixed count, or the room (in rems) the
/// strip has.
#[derive(Clone, Copy, Debug)]
pub(crate) enum TagBudget {
    Count(usize),
    Width(f32),
}

/// The "+N" badge for tags left out of a strip; its tooltip names them.
pub(crate) fn render_more_tags(
    id: &'static str,
    ix: usize,
    hidden: &[String],
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let tip = hidden.join(", ");
    div()
        .id((id, ix))
        .flex_shrink_0()
        .px_1p5()
        .py_0p5()
        .rounded_sm()
        .border_1()
        .border_color(theme.border)
        .text_color(theme.muted_foreground)
        .text_xs()
        .font_weight(FontWeight::NORMAL)
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .child(format!("+{}", hidden.len()))
        .into_any_element()
}

/// Estimated width in rems of a `text_xs()` tag pill, padding included.
pub(crate) fn tag_pill_rem(tag: &str) -> f32 {
    pill_rem(text_em(tag))
}

fn pill_rem(text_width_em: f32) -> f32 {
    text_width_em * 0.75 + 0.75
}

/// Estimated width in rems of the "+N" badge.
fn more_tags_badge_rem(hidden: usize) -> f32 {
    let digits = hidden.checked_ilog10().unwrap_or(0) + 1;
    pill_rem((digits + 1) as f32 * ASCII_CHAR_EM) // plus the '+'
}

/// Width in ems of an ASCII character `text_em` has no closer estimate for,
/// digits and '+' included.
const ASCII_CHAR_EM: f32 = 0.56;

/// Estimated width of `text` in ems of the UI font.
pub(crate) fn text_em(text: &str) -> f32 {
    text.chars()
        .map(|c| match c {
            'i' | 'l' | 'j' | 't' | 'f' | 'r' | '.' | ',' | ':' | '\'' | '|' => 0.32,
            'm' | 'w' | 'M' | 'W' => 0.88,
            c if c.is_uppercase() => 0.68,
            c if c.is_ascii() => ASCII_CHAR_EM,
            // Wide scripts and symbols.
            _ => 0.75,
        })
        .sum()
}

/// How many of `tags` (in order) fit in `budget`, keeping room for the
/// "+N" badge when some are left out. `is_icon` tags take an icon's width.
pub(crate) fn fit_tags(
    tags: &[&String],
    budget: TagBudget,
    is_icon: impl Fn(&str) -> bool,
) -> usize {
    let room = match budget {
        TagBudget::Count(n) => return tags.len().min(n),
        TagBudget::Width(room) => room,
    };
    const GAP: f32 = 0.25;
    let tag_width = |tag: &str| if is_icon(tag) { 1.0 } else { tag_pill_rem(tag) } + GAP;
    if tags.iter().map(|tag| tag_width(tag)).sum::<f32>() <= room + GAP {
        return tags.len();
    }
    let mut used = 0.0;
    for (n, tag) in tags.iter().enumerate() {
        let badge = more_tags_badge_rem(tags.len() - n - 1) + GAP;
        let w = tag_width(tag);
        if used + w + badge > room + GAP {
            return n;
        }
        used += w;
    }
    tags.len()
}

/// Render status-tag icons (`[display] status-icons` + `[tag-icons]`).
/// When `fixed_slots` is `true`, empty slots keep their width; when `false`,
/// only active icons are rendered. When `reverse` is `true` (for right-aligned
/// strips), slot 0 (`inbox`) is anchored on the far right so additional icons
/// grow smoothly to the left without shifting the right-edge icon.
pub(crate) fn render_status_icons(
    id_prefix: &'static str,
    item_ix: usize,
    tags: &[String],
    cfg: &AppConfig,
    muted_fg: Hsla,
    fixed_slots: bool,
    reverse: bool,
) -> Option<Div> {
    if cfg.status_icons.is_empty() {
        return None;
    }
    let mut resolved: Vec<(usize, Option<(&str, &'static str)>)> = cfg
        .resolve_status_slots(tags)
        .into_iter()
        .enumerate()
        .collect();
    if !fixed_slots && resolved.iter().all(|(_, hit)| hit.is_none()) {
        return None;
    }
    if reverse {
        resolved.reverse();
    }

    let mut strip = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .flex_shrink_0();

    for (slot_ix, hit) in resolved {
        match hit {
            Some((tag, icon_name)) => {
                let color = cfg.tag_icon_color(tag, muted_fg);
                let tip = tag_icon_tooltip(tag).to_string();
                let slot_id = (item_ix << 8) | slot_ix;
                strip = strip.child(
                    div()
                        .id((id_prefix, slot_id))
                        .w_4()
                        .h_4()
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .child(lucide_icon(icon_name).size_3p5().text_color(color)),
                );
            }
            None if fixed_slots => {
                strip = strip.child(div().w_4().h_4().flex_shrink_0());
            }
            None => {}
        }
    }

    Some(strip)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[::core::prelude::v1::test]
    fn tags_fill_the_room_and_leave_space_for_the_badge() {
        let owned = tags(&[
            "archive", "boza", "deleted", "draft", "work", "later", "todo",
        ]);
        let all: Vec<&String> = owned.iter().collect();
        let no_icons = |_: &str| false;
        // A fixed count stops there.
        assert_eq!(fit_tags(&all, TagBudget::Count(6), no_icons), 6);
        // Plenty of room: every tag.
        assert_eq!(fit_tags(&all, TagBudget::Width(100.0), no_icons), all.len());
        // Tight room: fewer, and what is shown plus the badge fits.
        let room = 12.0;
        let n = fit_tags(&all, TagBudget::Width(room), no_icons);
        assert!(n > 0 && n < all.len());
        let used: f32 = all[..n].iter().map(|t| tag_pill_rem(t) + 0.25).sum::<f32>()
            + tag_pill_rem(&format!("+{}", all.len() - n));
        assert!(used <= room, "{used} > {room}");
        // Icon tags take an icon's width, so more of them fit.
        assert!(fit_tags(&all, TagBudget::Width(room), |_| true) > n);
        // No room at all: only the badge.
        assert_eq!(fit_tags(&all, TagBudget::Width(0.0), no_icons), 0);
    }

    #[::core::prelude::v1::test]
    fn badge_width_matches_its_text() {
        for n in [0, 9, 10, 99, 100] {
            let text = tag_pill_rem(&format!("+{n}"));
            let badge = more_tags_badge_rem(n);
            assert!((badge - text).abs() < 1e-4, "+{n}: {badge} != {text}");
        }
    }
}
