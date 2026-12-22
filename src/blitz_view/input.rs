//! Pointer and keyboard input: forwarding events to Blitz, hover, cursor and copying the selection.

use atomic_refcell::AtomicRefCell;
use blitz_dom::{EventDriver, NoopEventHandler};
use blitz_traits::events::{
    BlitzPointerEvent, BlitzPointerId, MouseEventButton, MouseEventButtons, Point as BlitzPoint,
    PointerCoords, PointerDetails, UiEvent, UiEventData,
};
use blitz_traits::time::Timestamp;
use cursor_icon::CursorIcon;
use std::sync::Arc;

use super::*;

fn map_modifiers(mods: Modifiers) -> keyboard_types::Modifiers {
    let mut out = keyboard_types::Modifiers::empty();
    if mods.shift {
        out |= keyboard_types::Modifiers::SHIFT;
    }
    if mods.control {
        out |= keyboard_types::Modifiers::CONTROL;
    }
    if mods.alt {
        out |= keyboard_types::Modifiers::ALT;
    }
    if mods.platform {
        out |= keyboard_types::Modifiers::META;
    }
    out
}

fn map_cursor_icon(icon: CursorIcon) -> CursorStyle {
    match icon {
        CursorIcon::Pointer => CursorStyle::PointingHand,
        CursorIcon::Text | CursorIcon::VerticalText => CursorStyle::IBeam,
        CursorIcon::Grab => CursorStyle::OpenHand,
        CursorIcon::Grabbing => CursorStyle::ClosedHand,
        CursorIcon::NotAllowed | CursorIcon::NoDrop => CursorStyle::OperationNotAllowed,
        CursorIcon::EwResize | CursorIcon::ColResize => CursorStyle::ResizeLeftRight,
        CursorIcon::NsResize | CursorIcon::RowResize => CursorStyle::ResizeUpDown,
        CursorIcon::Crosshair => CursorStyle::Crosshair,
        _ => CursorStyle::Arrow,
    }
}

impl BlitzMailView {
    /// The pointer moved: Blitz's hover, the cursor and the hovered link.
    pub(super) fn mouse_moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let buttons = match event.pressed_button {
            Some(MouseButton::Left) => MouseEventButtons::Primary,
            Some(MouseButton::Right) => MouseEventButtons::Secondary,
            Some(MouseButton::Middle) => MouseEventButtons::Auxiliary,
            _ => MouseEventButtons::None,
        };
        let ptr = self.make_pointer_event(
            event.position,
            MouseEventButton::Main,
            buttons,
            event.modifiers,
        );
        let prev_cursor = self.cursor_style;
        let prev_href = self.hovered_href.clone();
        let had_selection = self.doc.has_text_selection();
        let now = self.now_timestamp();
        {
            let _guard = self.rt.enter();
            let mut driver = EventDriver::new(&mut self.doc, NoopEventHandler);
            driver.handle_ui_event(UiEvent::new(UiEventData::PointerMove(ptr), now));
        }
        self.refresh_hover_state();

        let dragging = !buttons.is_empty();
        if self.hovered_href != prev_href {
            let prev_link = shown_link(prev_href.as_deref());
            let link = shown_link(self.hovered_href.as_deref());
            if link != prev_link {
                cx.emit(BlitzViewEvent::LinkHovered(link));
            }
        }
        let changed = dragging
            || self.doc.has_changes()
            || self.doc.has_text_selection() != had_selection
            || self.cursor_style != prev_cursor
            || self.hovered_href != prev_href;
        if changed {
            if dragging || self.doc.has_changes() {
                self.dirty = true;
            }
            cx.notify();
        }
    }

    pub(super) fn now_timestamp(&self) -> Timestamp {
        Timestamp::from_duration(self.start_time.elapsed())
    }

    pub(super) fn make_pointer_event(
        &self,
        pos: Point<Pixels>,
        button: MouseEventButton,
        buttons: MouseEventButtons,
        mods: Modifiers,
    ) -> BlitzPointerEvent {
        let origin = self.origin.get();
        let zoom = self.zoom.max(0.1);
        let client_x = f32::from(pos.x - origin.x) / zoom;
        let client_y = f32::from(pos.y - origin.y) / zoom;
        let scroll = self.doc.viewport_scroll();
        let page_x = client_x + scroll.x as f32;
        let page_y = client_y + scroll.y as f32;

        BlitzPointerEvent {
            id: BlitzPointerId::MOUSE,
            is_primary: true,
            coords: PointerCoords {
                page_x,
                page_y,
                screen_x: f32::from(pos.x),
                screen_y: f32::from(pos.y),
                client_x,
                client_y,
            },
            button,
            buttons,
            mods: map_modifiers(mods),
            details: PointerDetails {
                pressure: if buttons.is_empty() { 0.0 } else { 0.5 },
                ..Default::default()
            },
            element: BlitzPoint::default(),
            active_pointers: Arc::new(AtomicRefCell::new(Vec::new())),
        }
    }

    pub(super) fn dispatch_pointer(&mut self, data: UiEventData, cx: &mut Context<Self>) {
        if self
            .guard(|this| this.dispatch_pointer_unguarded(data, cx))
            .is_none()
        {
            cx.notify();
        }
    }

    fn dispatch_pointer_unguarded(&mut self, data: UiEventData, cx: &mut Context<Self>) {
        let now = self.now_timestamp();
        {
            let _guard = self.rt.enter();
            let mut driver = EventDriver::new(&mut self.doc, NoopEventHandler);
            driver.handle_ui_event(UiEvent::new(data, now));
        }

        // Handle any link navigations triggered by clicking an <a> element.
        let nav_urls: Vec<String> = self
            .pending_nav
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default();
        for url in nav_urls {
            if let Some(fragment) = url.strip_prefix(&format!("{BASE_URL}#")) {
                if self.sizing == BlitzSizing::FillViewport {
                    let _guard = self.rt.enter();
                    self.doc.scroll_to_fragment(fragment);
                    self.dirty = true;
                }
            } else if url.starts_with("http://")
                || url.starts_with("https://")
                || url.starts_with("mailto:")
            {
                cx.open_url(&url);
            }
        }

        self.refresh_hover_state();
        self.dirty = true;
        cx.notify();
    }

    fn refresh_hover_state(&mut self) {
        self.cursor_style = self
            .doc
            .get_cursor()
            .map(map_cursor_icon)
            .unwrap_or(CursorStyle::Arrow);

        self.hovered_href = self.doc.get_hover_node_id().and_then(|mut id| {
            while let Some(node) = self.doc.get_node(id) {
                if let Some(el) = node.element_data()
                    && (*el.name.local).eq_ignore_ascii_case("a")
                    && let Some(href) = el
                        .attrs()
                        .iter()
                        .find(|a| (*a.name.local).eq_ignore_ascii_case("href"))
                        .map(|a| a.value.clone())
                {
                    return Some(href);
                }
                id = node.parent?;
            }
            None
        });
    }

    pub(super) fn copy_selection(
        &mut self,
        _: &CopySelection,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(text) = self.guard(|this| this.doc.get_selected_text()).flatten()
            && !text.is_empty()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }
}
