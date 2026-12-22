//! Shrinking mail that is wider than the view: fit factors and content measuring.

use blitz_html::HtmlDocument;

/// Smallest scale-down of an email this wide (CSS px) to fit `viewport_css`.
pub(super) const MIN_FIT: f32 = 0.5;

/// Layouts allowed after the first to settle the fit.
pub(super) const FIT_PASSES: usize = 2;

/// Overflow (CSS px) clipped instead of scaled away: a logo a few px wider
/// than its cell shouldn't shrink the whole email.
pub(super) const OVERFLOW_SLACK_CSS: f32 = 24.0;

/// Whether scaling down shrank an overflow (CSS px, before and after) the
/// way fixed-width content does. One that follows the pane's edge stays
/// about as wide however far the email is scaled.
pub(super) fn scaling_helped(before: f32, after: f32) -> bool {
    after < before * 0.75
}

/// The zoom factor (`MIN_FIT..=1`) that fits `min_content_css` into
/// `viewport_css` (CSS px at the unscaled zoom).
pub(super) fn fit_factor(viewport_css: f32, min_content_css: Option<f32>) -> f32 {
    match min_content_css {
        Some(min) if min > viewport_css => (viewport_css / min).clamp(MIN_FIT, 1.0),
        _ => 1.0,
    }
}

/// How wide the laid-out email is, in CSS px, overflow included: the right
/// edge of its furthest box. (Blitz's scrollable-overflow rect stops at table
/// boxes, so the root's says the page fits when a table inside is wider.)
/// Boxes inside a clipping (`overflow` not visible) box don't count: they
/// are cut at its edge anyway.
pub(super) fn measure_content_width_css(doc: &HtmlDocument) -> f32 {
    let Some(root) = doc.try_root_element() else {
        return 0.0;
    };
    let mut right: f32 = 0.0;
    let mut stack = vec![(root.id, 0.0f32)];
    while let Some((id, parent_x)) = stack.pop() {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        if node.element_data().is_none() {
            continue;
        }
        let l = node.final_layout();
        let x = parent_x + l.location.x;
        right = right.max(x + l.size.width);
        if !node.is_scroll_container() {
            stack.extend(node.children.iter().map(|&c| (c, x)));
        }
    }
    right
}

pub(super) fn measure_content_height_css(doc: &HtmlDocument) -> f32 {
    let mut h: f32 = 0.0;
    if let Some(root) = doc.try_root_element() {
        let l = root.final_layout();
        h = h.max(l.location.y + l.size.height.max(l.scrollable_overflow_rect.bottom()));
    }
    if let Some(body) = doc.find_body_node() {
        let l = body.final_layout();
        h = h.max(l.location.y + l.size.height.max(l.scrollable_overflow_rect.bottom()));
    }
    // Small bottom padding prevents descenders on the last line from clipping.
    (h + 8.0).ceil().max(40.0)
}
