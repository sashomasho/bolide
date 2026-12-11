use anyrender::ImageRenderer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use atomic_refcell::AtomicRefCell;
use blitz_dom::{DocumentConfig, EventDriver, NoopEventHandler, UserAgentStylesheet};
use blitz_html::HtmlDocument;
use blitz_traits::events::{
    BlitzPointerEvent, BlitzPointerId, MouseEventButton, MouseEventButtons, Point as BlitzPoint,
    PointerCoords, PointerDetails, UiEvent, UiEventData,
};
use blitz_traits::navigation::{NavigationOptions, NavigationProvider};
use blitz_traits::net::{NetHandler, NetProvider, Request};
use blitz_traits::shell::{ColorScheme, Viewport};
use blitz_traits::time::Timestamp;
use cursor_icon::CursorIcon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use image::{Frame, RgbaImage};
use smallvec::smallvec;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

actions!(blitz_view, [CopySelection]);

const BASE_URL: &str = "https://localhost/";

/// Network provider for Blitz that always permits inline `data:` URIs (used for
/// `cid:` email attachments) and gates `http:`/`https:` requests on the user's
/// remote-image toggle.
struct EmailNetProvider {
    inner: blitz_net::Provider,
    allow_remote: bool,
}

impl EmailNetProvider {
    fn new(allow_remote: bool, net_version: Arc<AtomicU64>) -> Self {
        let waker = Arc::new(move |_doc_id: usize| {
            net_version.fetch_add(1, Ordering::Release);
        });
        Self {
            inner: blitz_net::Provider::new(Some(waker)),
            allow_remote,
        }
    }
}

impl NetProvider for EmailNetProvider {
    fn fetch(&self, doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let scheme = request.url.scheme();
        if scheme == "data" || (self.allow_remote && (scheme == "http" || scheme == "https")) {
            self.inner.fetch(doc_id, request, handler);
        } else {
            let url = request.url.to_string();
            handler.error(url, "remote resource blocked by email viewer".to_string());
        }
    }
}

/// Captures link clicks from Blitz so GPUI can open external links in the
/// system browser or scroll to in-page `#fragment` anchors.
struct EmailNavigationProvider {
    pending: Arc<Mutex<Vec<String>>>,
}

impl NavigationProvider for EmailNavigationProvider {
    fn navigate_to(&self, options: NavigationOptions) {
        if let Ok(mut queue) = self.pending.lock() {
            queue.push(options.url.to_string());
        }
    }
}

pub struct BlitzMailView {
    focus_handle: FocusHandle,
    rt: Arc<tokio::runtime::Runtime>,
    html: String,
    allow_remote_images: bool,
    net_version: Arc<AtomicU64>,
    last_net_version: u64,
    pending_nav: Arc<Mutex<Vec<String>>>,
    start_time: Instant,
    doc: HtmlDocument,
    renderer: VelloCpuImageRenderer,
    /// Physical pixel dimensions currently rendered in `cached_image`.
    rendered_size: (u32, u32),
    /// Window-relative logical bounds of this pane.
    bounds: Bounds<Pixels>,
    /// Logical pane dimensions last observed from GPUI layout.
    layout_size: (u32, u32),
    scale_factor: f32,
    cursor_style: CursorStyle,
    hovered_href: Option<String>,
    dirty: bool,
    cached_image: Option<Arc<RenderImage>>,
    retired_images: Vec<Arc<RenderImage>>,
}

impl Focusable for BlitzMailView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl BlitzMailView {
    pub fn new(html: String, allow_remote_images: bool, cx: &mut Context<Self>) -> Self {
        let rt = Arc::new(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("failed to start tokio runtime for Blitz"),
        );

        let net_version = Arc::new(AtomicU64::new(0));
        let pending_nav = Arc::new(Mutex::new(Vec::new()));
        let initial_size = (600, 600);
        let doc = Self::build_document(
            &rt,
            &html,
            allow_remote_images,
            net_version.clone(),
            pending_nav.clone(),
            initial_size,
            1.0,
        );

        // Watch for async resource loads (remote images/stylesheets) and repaint when ready.
        let poll_version = net_version.clone();
        cx.spawn(async move |this, cx| {
            let mut seen = poll_version.load(Ordering::Acquire);
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
                let current = poll_version.load(Ordering::Acquire);
                if current != seen {
                    seen = current;
                    let res = this.update(cx, |this, cx| {
                        this.on_network_update(cx);
                    });
                    if res.is_err() {
                        break;
                    }
                }
            }
        })
        .detach();

        let renderer = VelloCpuImageRenderer::new(initial_size.0, initial_size.1);

        Self {
            focus_handle: cx.focus_handle(),
            rt,
            html,
            allow_remote_images,
            net_version,
            last_net_version: 0,
            pending_nav,
            start_time: Instant::now(),
            doc,
            renderer,
            rendered_size: (0, 0),
            bounds: Bounds::default(),
            layout_size: initial_size,
            scale_factor: 1.0,
            cursor_style: CursorStyle::Arrow,
            hovered_href: None,
            dirty: true,
            cached_image: None,
            retired_images: Vec::new(),
        }
    }

    fn build_document(
        rt: &tokio::runtime::Runtime,
        html: &str,
        allow_remote_images: bool,
        net_version: Arc<AtomicU64>,
        pending_nav: Arc<Mutex<Vec<String>>>,
        physical_size: (u32, u32),
        scale: f32,
    ) -> HtmlDocument {
        let _guard = rt.enter();
        let net_provider = Arc::new(EmailNetProvider::new(allow_remote_images, net_version));
        let nav_provider = Arc::new(EmailNavigationProvider {
            pending: pending_nav,
        });
        HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport {
                    window_size: physical_size,
                    hidpi_scale: scale,
                    color_scheme: ColorScheme::Light,
                    zoom: 1.0,
                }),
                base_url: Some(BASE_URL.to_string()),
                ua_stylesheets: vec![UserAgentStylesheet::default_sheet()],
                net_provider: Some(net_provider),
                navigation_provider: Some(nav_provider),
                ..Default::default()
            },
        )
    }

    pub fn set_allow_remote_images(&mut self, allow: bool, cx: &mut Context<Self>) {
        if self.allow_remote_images == allow {
            return;
        }
        self.allow_remote_images = allow;
        let phys_w = ((self.layout_size.0 as f32) * self.scale_factor)
            .round()
            .max(1.0) as u32;
        let phys_h = ((self.layout_size.1 as f32) * self.scale_factor)
            .round()
            .max(1.0) as u32;
        self.doc = Self::build_document(
            &self.rt,
            &self.html,
            allow,
            self.net_version.clone(),
            self.pending_nav.clone(),
            (phys_w, phys_h),
            self.scale_factor,
        );
        self.dirty = true;
        cx.notify();
    }

    fn on_network_update(&mut self, cx: &mut Context<Self>) {
        let _guard = self.rt.enter();
        self.doc.handle_messages();
        self.last_net_version = self.net_version.load(Ordering::Acquire);
        self.dirty = true;
        cx.notify();
    }

    fn update_layout_bounds(&mut self, bounds: Bounds<Pixels>, scale: f32, cx: &mut Context<Self>) {
        let prev_bounds = self.bounds;
        self.bounds = bounds;
        let logical_w = f32::from(bounds.size.width).round().max(1.0) as u32;
        let logical_h = f32::from(bounds.size.height).round().max(1.0) as u32;
        let size_changed = (f32::from(prev_bounds.size.width) - f32::from(bounds.size.width)).abs() > 0.5
            || (f32::from(prev_bounds.size.height) - f32::from(bounds.size.height)).abs() > 0.5;
        if size_changed || self.layout_size != (logical_w, logical_h) || (self.scale_factor - scale).abs() > 0.01 {
            self.layout_size = (logical_w, logical_h);
            self.scale_factor = scale;
            self.dirty = true;
            cx.notify();
        }
    }

    fn now_timestamp(&self) -> Timestamp {
        Timestamp::from_duration(self.start_time.elapsed())
    }

    fn make_pointer_event(
        &self,
        pos: Point<Pixels>,
        button: MouseEventButton,
        buttons: MouseEventButtons,
        mods: Modifiers,
    ) -> BlitzPointerEvent {
        let client_x = f32::from(pos.x - self.bounds.origin.x);
        let client_y = f32::from(pos.y - self.bounds.origin.y);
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

    fn dispatch_pointer(&mut self, data: UiEventData, cx: &mut Context<Self>) {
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
                let _guard = self.rt.enter();
                self.doc.scroll_to_fragment(fragment);
                self.dirty = true;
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
                if let Some(el) = node.element_data() {
                    if (&*el.name.local).eq_ignore_ascii_case("a") {
                        if let Some(href) = el
                            .attrs()
                            .iter()
                            .find(|a| (&*a.name.local).eq_ignore_ascii_case("href"))
                            .map(|a| a.value.clone())
                        {
                            return Some(href);
                        }
                    }
                }
                id = node.parent?;
            }
            None
        });
    }

    fn copy_selection(&mut self, _: &CopySelection, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.doc.get_selected_text() {
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    }

    fn ensure_rendered(&mut self, window: &mut Window) {
        // Free previously retired GPU textures now that we have a `&mut Window`.
        for old in self.retired_images.drain(..) {
            let _ = window.drop_image(old);
        }

        // Wait until GPUI layout has measured real pane bounds so we never flash a stretched 600x600 placeholder.
        let logical_w = f32::from(self.bounds.size.width);
        let logical_h = f32::from(self.bounds.size.height);
        if logical_w < 1.0 || logical_h < 1.0 {
            return;
        }

        let scale = window.scale_factor().max(1.0);
        let scale_changed = (self.scale_factor - scale).abs() > 0.01;
        self.scale_factor = scale;
        let phys_w = (logical_w * scale).round().max(1.0) as u32;
        let phys_h = (logical_h * scale).round().max(1.0) as u32;

        let _guard = self.rt.enter();
        self.doc.handle_messages();

        let current_net = self.net_version.load(Ordering::Acquire);
        if current_net != self.last_net_version {
            self.last_net_version = current_net;
            self.dirty = true;
        }

        if self.rendered_size != (phys_w, phys_h) || scale_changed {
            self.doc.set_viewport(Viewport {
                window_size: (phys_w, phys_h),
                hidpi_scale: scale,
                color_scheme: ColorScheme::Light,
                zoom: 1.0,
            });
            self.renderer.resize(phys_w, phys_h);
            self.rendered_size = (phys_w, phys_h);
            self.dirty = true;
        }

        if !self.dirty && !self.doc.has_changes() && self.cached_image.is_some() {
            return;
        }

        let now = self.now_timestamp();
        self.doc.resolve_frame(now);

        // Critical: VelloCpuImageRenderer::render_to_vec does not clear prior draw commands;
        // without reset(), each repaint stacks on top of the previous frame and crushes AA edges.
        self.renderer.reset();

        let mut buf = Vec::with_capacity(phys_w as usize * phys_h as usize * 4);
        self.renderer.render_to_vec(
            |scene| {
                blitz_paint::paint_scene(scene, &mut self.doc, scale as f64, phys_w, phys_h, 0, 0);
            },
            &mut buf,
        );

        // Composite premultiplied RGBA over opaque white and convert to BGRA in-place for GPUI RenderImage.
        for px in buf.chunks_exact_mut(4) {
            let [r, g, b, a] = [px[0], px[1], px[2], px[3]];
            let inv_a = 255 - a;
            px[0] = b.saturating_add(inv_a);
            px[1] = g.saturating_add(inv_a);
            px[2] = r.saturating_add(inv_a);
            px[3] = 255;
        }

        if let Some(rgba_img) = RgbaImage::from_raw(phys_w, phys_h, buf) {
            let render_image = Arc::new(RenderImage::new(smallvec![Frame::new(rgba_img)]));
            if let Some(prev) = self.cached_image.replace(render_image) {
                self.retired_images.push(prev);
            }
        }
        self.dirty = false;
    }
}

impl Render for BlitzMailView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_rendered(window);

        let view = cx.entity();
        let scale = window.scale_factor().max(1.0);
        let image = self.cached_image.clone();
        let hovered_href = self.hovered_href.clone();

        div()
            .id("blitz-scroll-area")
            .track_focus(&self.focus_handle)
            .key_context("BlitzMailView")
            .on_action(cx.listener(Self::copy_selection))
            .cursor(self.cursor_style)
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgb(0xffffff))
            .on_hover(cx.listener(|this, hovered: &bool, _window, cx| {
                if !*hovered && (this.hovered_href.is_some() || this.cursor_style != CursorStyle::Arrow) {
                    this.hovered_href = None;
                    this.cursor_style = CursorStyle::Arrow;
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus_handle, cx);
                    let ptr = this.make_pointer_event(
                        event.position,
                        MouseEventButton::Main,
                        MouseEventButtons::Primary,
                        event.modifiers,
                    );
                    this.dispatch_pointer(UiEventData::PointerDown(ptr), cx);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _window, cx| {
                    let ptr = this.make_pointer_event(
                        event.position,
                        MouseEventButton::Main,
                        MouseEventButtons::None,
                        event.modifiers,
                    );
                    this.dispatch_pointer(UiEventData::PointerUp(ptr), cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                let buttons = match event.pressed_button {
                    Some(MouseButton::Left) => MouseEventButtons::Primary,
                    Some(MouseButton::Right) => MouseEventButtons::Secondary,
                    Some(MouseButton::Middle) => MouseEventButtons::Auxiliary,
                    _ => MouseEventButtons::None,
                };
                let ptr = this.make_pointer_event(
                    event.position,
                    MouseEventButton::Main,
                    buttons,
                    event.modifiers,
                );
                let prev_cursor = this.cursor_style;
                let prev_href = this.hovered_href.clone();
                let had_selection = this.doc.has_text_selection();
                let now = this.now_timestamp();
                {
                    let _guard = this.rt.enter();
                    let mut driver = EventDriver::new(&mut this.doc, NoopEventHandler);
                    driver.handle_ui_event(UiEvent::new(UiEventData::PointerMove(ptr), now));
                }
                this.refresh_hover_state();

                // Avoid full CPU repaint on every idle mouse move unless dragging, hovered style changed, or cursor/link changed.
                let dragging = !buttons.is_empty();
                let changed = dragging
                    || this.doc.has_changes()
                    || this.doc.has_text_selection() != had_selection
                    || this.cursor_style != prev_cursor
                    || this.hovered_href != prev_href;
                if changed {
                    if dragging || this.doc.has_changes() {
                        this.dirty = true;
                    }
                    cx.notify();
                }
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _window, cx| {
                let delta = event.delta.pixel_delta(px(36.0));
                let dx = f64::from(f32::from(delta.x));
                let dy = f64::from(f32::from(delta.y));
                let _guard = this.rt.enter();
                if this.doc.scroll_viewport_by_has_changed(dx, dy) {
                    this.dirty = true;
                    cx.notify();
                }
            }))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let needs_update = view.read(cx).bounds != bounds
                            || (view.read(cx).scale_factor - scale).abs() > 0.01;
                        if needs_update {
                            let view = view.clone();
                            // Defer past the current prepaint pass so cx.notify() immediately
                            // schedules the next frame instead of waiting for user input.
                            window.defer(cx, move |_window, cx| {
                                view.update(cx, |this, cx| {
                                    this.update_layout_bounds(bounds, scale, cx);
                                });
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .when_some(image, |el, render_img| {
                let (rw, rh) = self.rendered_size;
                el.child(
                    img(render_img)
                        .w(px(rw as f32 / scale))
                        .h(px(rh as f32 / scale)),
                )
            })
            .when_some(hovered_href, |el, href| {
                el.child(
                    div()
                        .absolute()
                        .left_2()
                        .bottom_2()
                        .max_w(px(520.0))
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .bg(rgba(0x111827dd))
                        .text_color(rgb(0xf9fafb))
                        .text_xs()
                        .truncate()
                        .child(href),
                )
            })
    }
}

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
