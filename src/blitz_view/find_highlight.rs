//! Find-in-thread highlighting inside the HTML: marking matches in the DOM and locating the active one.

use crate::mail::find::find_matches_in_text;
use blitz_dom::{Attribute, NodeId, QualName, local_name, ns};
use blitz_html::HtmlDocument;

use super::*;

/// Unwrap all previously inserted `<mark class="gpui-find">` elements in place
/// and coalesce adjacent text nodes back into single text nodes so subsequent
/// queries match seamlessly across the original unbroken text.
pub(super) fn clear_dom_find_highlights(doc: &mut HtmlDocument, mark_nodes: &mut Vec<NodeId>) {
    if mark_nodes.is_empty() {
        return;
    }
    let mut touched_parents: Vec<NodeId> = Vec::new();
    {
        let mut mutator = doc.mutate();
        for mark_id in mark_nodes.drain(..) {
            if let Some(parent_id) = mutator.parent_id(mark_id) {
                if !touched_parents.contains(&parent_id) {
                    touched_parents.push(parent_id);
                }
                let children = mutator.child_ids(mark_id);
                mutator.replace_node_with(mark_id, &children);
            }
        }
    }

    // Merge consecutive text-node siblings in every touched parent.
    let mut merges: Vec<(NodeId, String, Vec<NodeId>)> = Vec::new();
    for parent_id in touched_parents {
        let Some(parent) = doc.get_node(parent_id) else {
            continue;
        };
        let children: Vec<NodeId> = parent.children.to_vec();
        let mut run_first: Option<NodeId> = None;
        let mut run_text = String::new();
        let mut run_extras: Vec<NodeId> = Vec::new();

        let flush = |run_first: &mut Option<NodeId>,
                     run_text: &mut String,
                     run_extras: &mut Vec<NodeId>,
                     merges: &mut Vec<(NodeId, String, Vec<NodeId>)>| {
            if let Some(first_id) = run_first.take() {
                if !run_extras.is_empty() {
                    merges.push((
                        first_id,
                        std::mem::take(run_text),
                        std::mem::take(run_extras),
                    ));
                } else {
                    run_text.clear();
                }
            }
        };

        for child_id in children {
            if let Some(text) = doc.get_node(child_id).and_then(|n| n.text_data()) {
                if run_first.is_none() {
                    run_first = Some(child_id);
                    run_text.push_str(&text.content);
                } else {
                    run_text.push_str(&text.content);
                    run_extras.push(child_id);
                }
            } else {
                flush(&mut run_first, &mut run_text, &mut run_extras, &mut merges);
            }
        }
        flush(&mut run_first, &mut run_text, &mut run_extras, &mut merges);
    }

    if !merges.is_empty() {
        let mut mutator = doc.mutate();
        for (first_id, combined, extras) in merges {
            mutator.set_node_text(first_id, &combined);
            for extra_id in extras {
                mutator.remove_and_drop_node(extra_id);
            }
        }
    }
}

/// Flip only the active highlight class between `old_active` and `new_active`
/// in O(1) without touching any text nodes or images.
pub(super) fn update_active_mark_class(
    doc: &mut HtmlDocument,
    mark_nodes: &[NodeId],
    old_active: Option<usize>,
    new_active: Option<usize>,
) {
    let class_attr = QualName::new(None, ns!(), local_name!("class"));
    let mut mutator = doc.mutate();
    if let Some(old_id) = old_active.and_then(|ix| mark_nodes.get(ix).copied()) {
        mutator.set_attribute(old_id, class_attr.clone(), "gpui-find");
    }
    if let Some(new_id) = new_active.and_then(|ix| mark_nodes.get(ix).copied()) {
        mutator.set_attribute(new_id, class_attr, "gpui-find gpui-find-cur");
    }
}

/// Walk visible text nodes in document order and wrap smart-case matches of
/// `query` in `<mark class="gpui-find">` elements in place.
pub(super) fn apply_dom_find_highlights(
    doc: &mut HtmlDocument,
    query: &str,
    active_match: Option<usize>,
) -> Vec<NodeId> {
    if query.is_empty() {
        return Vec::new();
    }

    let start_id = doc
        .find_body_node()
        .map(|n| n.id)
        .unwrap_or_else(|| doc.root_node().id);

    // Collect matching text nodes in pre-order (document order).
    let mut targets: Vec<(NodeId, String, Vec<std::ops::Range<usize>>)> = Vec::new();
    let mut stack = vec![start_id];
    while let Some(node_id) = stack.pop() {
        let Some(node) = doc.get_node(node_id) else {
            continue;
        };
        if let Some(el) = node.element_data() {
            let tag = el.name.local.as_ref();
            if matches!(
                tag,
                "script" | "style" | "title" | "head" | "noscript" | "svg"
            ) {
                continue;
            }
            if doc.resolved_style_value(node_id, "display") == "none" {
                continue;
            }
            for &child_id in node.children.iter().rev() {
                stack.push(child_id);
            }
        } else if let Some(text) = node.text_data() {
            if !text.content.trim().is_empty() {
                let matches = find_matches_in_text(&text.content, query);
                if !matches.is_empty() {
                    targets.push((node_id, text.content.clone(), matches));
                }
            }
        } else {
            for &child_id in node.children.iter().rev() {
                stack.push(child_id);
            }
        }
    }

    if targets.is_empty() {
        return Vec::new();
    }

    let mark_tag = QualName::new(None, ns!(html), local_name!("mark"));
    let class_attr = QualName::new(None, ns!(), local_name!("class"));
    let mut mark_nodes = Vec::new();
    let mut mutator = doc.mutate();

    for (text_node_id, text, matches) in targets {
        let mut replacements: Vec<NodeId> = Vec::with_capacity(matches.len() * 2 + 1);
        let mut last = 0usize;
        for range in matches {
            if range.start > last {
                replacements.push(mutator.create_text_node(&text[last..range.start]));
            }
            let match_ix = mark_nodes.len();
            let class_val = if active_match == Some(match_ix) {
                "gpui-find gpui-find-cur"
            } else {
                "gpui-find"
            };
            let mark_id = mutator.create_element(
                mark_tag.clone(),
                vec![Attribute {
                    name: class_attr.clone(),
                    value: class_val.to_string(),
                }],
            );
            let inner_text = mutator.create_text_node(&text[range.clone()]);
            mutator.append_children(mark_id, &[inner_text]);
            mark_nodes.push(mark_id);
            replacements.push(mark_id);
            last = range.end;
        }
        if last < text.len() {
            replacements.push(mutator.create_text_node(&text[last..]));
        }
        mutator.replace_node_with(text_node_id, &replacements);
    }

    mark_nodes
}

impl BlitzMailView {
    /// Highlight in-thread find matches **in-place** inside the live Blitz DOM
    /// (without rebuilding the document or re-decoding images) and return how
    /// many visible text matches were found.
    pub fn set_find_highlight(
        &mut self,
        query: &str,
        active_match: Option<usize>,
        cx: &mut Context<Self>,
    ) -> usize {
        self.guard(|this| this.set_find_highlight_unguarded(query, active_match, cx))
            .unwrap_or_else(|| {
                cx.notify();
                0
            })
    }

    fn set_find_highlight_unguarded(
        &mut self,
        query: &str,
        active_match: Option<usize>,
        cx: &mut Context<Self>,
    ) -> usize {
        if self.find_query == query && self.find_active_match == active_match {
            return self.find_mark_nodes.len();
        }

        let _guard = self.rt.enter();
        if self.find_query == query {
            // Fast O(1) path for stepping n/p: only flip the active class on 2 `<mark>` nodes!
            update_active_mark_class(
                &mut self.doc,
                &self.find_mark_nodes,
                self.find_active_match,
                active_match,
            );
            self.find_active_match = active_match;
            self.dirty = true;
            cx.notify();
            return self.find_mark_nodes.len();
        }

        clear_dom_find_highlights(&mut self.doc, &mut self.find_mark_nodes);
        self.find_query.clear();
        self.find_query.push_str(query);
        self.find_active_match = active_match;
        if !query.is_empty() {
            self.find_mark_nodes = apply_dom_find_highlights(&mut self.doc, query, active_match);
        }
        self.dirty = true;
        cx.notify();
        self.find_mark_nodes.len()
    }

    /// Logical Y coordinate (within this Blitz pane) of the active highlighted
    /// find match, resolving layout first if the document has pending DOM mutations.
    pub fn active_match_y_logical(&mut self) -> Option<f32> {
        self.guard(Self::active_match_y_logical_unguarded).flatten()
    }

    fn active_match_y_logical_unguarded(&mut self) -> Option<f32> {
        let active_ix = self.find_active_match?;
        let mut cur_id = *self.find_mark_nodes.get(active_ix)?;
        if self.dirty || self.rendered_size == (0, 0) {
            let now = self.now_timestamp();
            let _guard = self.rt.enter();
            self.doc.resolve_frame(now);
        }
        let mut y_css = 0.0f32;
        while let Some(node) = self.doc.get_node(cur_id) {
            y_css += node.final_layout().location.y;
            match node.parent {
                Some(parent_id) => cur_id = parent_id,
                None => break,
            }
        }
        Some(y_css * self.zoom.max(0.1))
    }
}
