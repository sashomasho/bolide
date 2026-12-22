use crate::config::AppConfig;
use crate::find::find_matches_in_text;
use crate::zoom::AppZoom;
use anyrender::ImageRenderer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use atomic_refcell::AtomicRefCell;
use blitz_dom::{
    Attribute, DocumentConfig, EventDriver, FontContext, LocalName, NodeId, NoopEventHandler,
    Point as DomPoint, QualName, UserAgentStylesheet, local_name, ns,
};
use blitz_html::HtmlDocument;
use blitz_traits::events::{
    BlitzPointerEvent, BlitzPointerId, MouseEventButton, MouseEventButtons, Point as BlitzPoint,
    PointerCoords, PointerDetails, UiEvent, UiEventData,
};
use blitz_traits::navigation::{NavigationOptions, NavigationProvider};
use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request};
use blitz_traits::shell::{ColorScheme, Viewport};
use blitz_traits::time::Timestamp;
use cursor_icon::CursorIcon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use image::{Frame, RgbaImage};
use smallvec::smallvec;
use std::cell::Cell;
use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::{Duration, Instant};

actions!(blitz_view, [CopySelection]);

const BASE_URL: &str = "https://localhost/";
/// Maximum physical pixel height per GPU tile when rendering tall auto-height emails.
const MAX_TILE_HEIGHT_PX: u32 = 1024;
/// Tiles drawn past each edge of the visible part, ahead of scrolling.
const OVERSCAN_TILES: u32 = 1;
/// Tiles kept (as textures) past each edge of the visible part; farther ones are freed.
const KEEP_TILES: u32 = 3;
/// Sanity limit on an auto-height email's height in logical px.
const MAX_CONTENT_HEIGHT: f32 = 1_000_000.0;
/// Default CSS viewport height used during auto-height layout (for `vh` units).
const AUTO_LAYOUT_VIEWPORT_H_CSS: f32 = 800.0;

/// Shared in-memory cache of fetched remote `http(s)` email resources (images,
/// stylesheets) so rebuilding the Blitz DOM (e.g. for Find in Thread highlights
/// or reopening a thread) replays cached bytes synchronously with zero network
/// refetch and zero missing-image flicker.
type NetResourceCache = Arc<Mutex<HashMap<String, (String, Bytes)>>>;

const MAX_NET_CACHE_ENTRIES: usize = 256;

/// App-wide shared Blitz resources stored in GPUI's `Global` map so opening
/// multiple HTML messages in a thread reuses a single tokio runtime, font
/// discovery cache, and remote resource cache.
/// The CPU rasterizer, shared: each one starts its own pool of worker threads.
type SharedRenderer = Arc<Mutex<VelloCpuImageRenderer>>;

struct BlitzGlobals {
    rt: Arc<tokio::runtime::Runtime>,
    font_ctx: FontContext,
    net_cache: NetResourceCache,
    renderer: SharedRenderer,
}

impl Global for BlitzGlobals {}

impl BlitzGlobals {
    fn get_or_init(
        cx: &mut App,
    ) -> (
        Arc<tokio::runtime::Runtime>,
        FontContext,
        NetResourceCache,
        SharedRenderer,
    ) {
        if !cx.has_global::<Self>() {
            let rt = Arc::new(
                tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                    .expect("failed to start shared tokio runtime for Blitz"),
            );
            let font_ctx = FontContext::new();
            let net_cache = Arc::new(Mutex::new(HashMap::new()));
            cx.set_global(Self {
                rt,
                font_ctx,
                net_cache,
                renderer: Arc::new(Mutex::new(VelloCpuImageRenderer::new(600, 600))),
            });
        }
        let g = cx.global::<Self>();
        (
            g.rt.clone(),
            g.font_ctx.clone(),
            g.net_cache.clone(),
            g.renderer.clone(),
        )
    }
}

/// How `BlitzMailView` sizes itself inside its parent GPUI container.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BlitzSizing {
    /// Fill the parent viewport and handle mouse-wheel scrolling internally
    /// (used for standalone `--file` / `--sample` views).
    FillViewport,
    /// Grow vertically to the email's laid-out document height and paint in
    /// vertical tiles, letting an outer GPUI scroll container scroll the thread.
    AutoHeight,
}

/// Wraps a `NetHandler` to record fetched remote bytes in the shared in-memory
/// cache before forwarding to Blitz.
struct CachingNetHandler {
    request_url: String,
    cache: NetResourceCache,
    inner: Box<dyn NetHandler>,
}

impl NetHandler for CachingNetHandler {
    fn bytes(self: Box<Self>, resolved_url: String, bytes: Bytes) {
        if let Ok(mut map) = self.cache.lock() {
            if map.len() >= MAX_NET_CACHE_ENTRIES && !map.contains_key(&self.request_url) {
                map.clear();
            }
            map.insert(self.request_url, (resolved_url.clone(), bytes.clone()));
        }
        self.inner.bytes(resolved_url, bytes);
    }

    fn error(self: Box<Self>, url: String, error: String) {
        self.inner.error(url, error);
    }
}

/// Network provider for Blitz that always permits inline `data:` URIs (used for
/// `cid:` email attachments), replays cached `http(s)` resources synchronously,
/// and gates live `http:`/`https:` requests on the user's remote-image toggle.
struct EmailNetProvider {
    inner: blitz_net::Provider,
    allow_remote: bool,
    cache: NetResourceCache,
    /// Bumped when a resource arrives, so the view repaints.
    net_version: Arc<AtomicU64>,
}

impl EmailNetProvider {
    fn new(allow_remote: bool, net_version: Arc<AtomicU64>, cache: NetResourceCache) -> Self {
        let bump = net_version.clone();
        let waker = Arc::new(move |_doc_id: usize| {
            bump.fetch_add(1, Ordering::Release);
        });
        Self {
            inner: blitz_net::Provider::new(Some(waker)),
            allow_remote,
            cache,
            net_version,
        }
    }
}

impl NetProvider for EmailNetProvider {
    fn fetch(&self, doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let scheme = request.url.scheme();
        if scheme == "data" {
            self.inner.fetch(doc_id, request, handler);
        } else if self.allow_remote && (scheme == "http" || scheme == "https") {
            let key = request.url.to_string();
            let cached = self
                .cache
                .lock()
                .ok()
                .and_then(|map| map.get(&key).cloned());
            if let Some((resolved_url, bytes)) = cached {
                handler.bytes(resolved_url, bytes);
                // Fetches can start mid-layout (a background image once the
                // stylesheets are in): a replay there has to ask for the
                // repaint a download would.
                self.net_version.fetch_add(1, Ordering::Release);
            } else {
                let wrapped = Box::new(CachingNetHandler {
                    request_url: key,
                    cache: self.cache.clone(),
                    inner: handler,
                });
                self.inner.fetch(doc_id, request, wrapped);
            }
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

#[derive(Clone)]
struct RenderedTile {
    image: Arc<RenderImage>,
    width_px: u32,
    height_px: u32,
    /// The `BlitzMailView::generation` it was drawn from; older ones are
    /// shown until their redraw lands.
    generation: u64,
}

/// Timings of the last layout and tile drawing, for the perf stats.
#[derive(Copy, Clone, Default)]
pub struct RenderStats {
    /// Last full layout (style, layout, table rescue).
    pub layout_ms: Option<f32>,
    /// Last batch of tiles: recording (UI thread) and rasterizing (background).
    pub record_ms: f32,
    pub raster_ms: Option<f32>,
    pub drawn: usize,
    /// Tiles held now, and in the whole document.
    pub kept: usize,
    pub total: u32,
}

/// Geometry of the laid-out auto-height document, in physical px.
#[derive(Copy, Clone, PartialEq)]
struct TileGeometry {
    phys_w: u32,
    total_phys_h: u32,
    total_scale: f32,
}

impl TileGeometry {
    fn count(&self) -> u32 {
        self.total_phys_h.div_ceil(MAX_TILE_HEIGHT_PX)
    }

    /// Tiles overlapping logical rows `lo..hi` of the card (`scale`: px per
    /// logical px), widened by `extra` tiles each way.
    fn tiles_for(&self, (lo, hi): (f32, f32), scale: f32, extra: u32) -> std::ops::Range<u32> {
        let count = self.count();
        let top = ((lo.max(0.0) * scale) as u32 / MAX_TILE_HEIGHT_PX).min(count);
        let bottom = if hi > lo {
            ((hi * scale).ceil() as u32)
                .div_ceil(MAX_TILE_HEIGHT_PX)
                .min(count)
        } else {
            top
        };
        top.saturating_sub(extra)..(bottom + extra).min(count)
    }

    /// Top and height of tile `ix`, in physical px.
    fn tile(&self, ix: u32) -> (u32, u32) {
        let top = ix * MAX_TILE_HEIGHT_PX;
        (top, (self.total_phys_h - top).min(MAX_TILE_HEIGHT_PX))
    }
}

pub struct BlitzMailView {
    focus_handle: FocusHandle,
    sizing: BlitzSizing,
    rt: Arc<tokio::runtime::Runtime>,
    font_ctx: FontContext,
    net_cache: NetResourceCache,
    html: String,
    find_query: String,
    find_active_match: Option<usize>,
    find_mark_nodes: Vec<NodeId>,
    allow_remote_images: bool,
    net_version: Arc<AtomicU64>,
    last_net_version: u64,
    pending_nav: Arc<Mutex<Vec<String>>>,
    start_time: Instant,
    doc: HtmlDocument,
    renderer: SharedRenderer,
    /// Physical pixel width/height last laid out.
    rendered_size: (u32, u32),
    /// Computed logical content height in GPUI pixels (used in `AutoHeight` mode).
    content_height_logical: f32,
    /// Window-relative origin updated cheaply during prepaint without scheduling a redraw
    /// (scrolling changes origin every frame without requiring any Blitz relayout/repaint).
    origin: Rc<Cell<Point<Pixels>>>,
    /// Window-relative logical size of this pane.
    pane_size: Size<Pixels>,
    /// Logical pane dimensions last observed from GPUI layout.
    layout_size: (u32, u32),
    scale_factor: f32,
    /// Zoom the document is laid out at: the app's HTML zoom times `fit`.
    zoom: f32,
    /// Below 1 when the email is wider than the pane and is scaled down to fit
    /// (never below `MIN_FIT`).
    fit: f32,
    /// The narrowest the email lays out, in CSS px, once it has been seen to
    /// overflow; later widths compute their `fit` from it before layout.
    min_content_css: Option<f32>,
    /// Set once scaling down was seen not to help: what overflows follows
    /// the pane's edge (a box Blitz keeps narrower than its content), so the
    /// email stays at full size and the sliver past the edge is clipped.
    fit_disabled: bool,
    cursor_style: CursorStyle,
    hovered_href: Option<String>,
    dirty: bool,
    /// By tile index from the top (`FillViewport`: the one tile, 0).
    tiles: HashMap<u32, RenderedTile>,
    retired_images: Vec<Arc<RenderImage>>,
    /// Bumped whenever the document is laid out again (content, size, hover).
    generation: u64,
    /// `AutoHeight`: the laid-out document's tile geometry.
    geometry: Option<TileGeometry>,
    /// `AutoHeight`: logical rows of the card on screen, from prepaint.
    visible: Rc<Cell<(f32, f32)>>,
    /// `AutoHeight`: the tiles wanted for the last `visible` (with overscan).
    wanted: Rc<Cell<(u32, u32)>>,
    /// `AutoHeight`: tiles being rasterized on a background thread.
    raster_job: Option<Task<()>>,
    stats: RenderStats,
    /// Blitz panicked on this document: it is left alone from then on (its
    /// state is unknown) and a notice is shown. Mail is untrusted input and
    /// Blitz is a beta; a panic here would otherwise bring down the app.
    failed: bool,
    /// `Failed` was emitted and the tiles let go.
    failure_shown: bool,
}

/// `f(state)`, or `None` if it panicked.
fn guarded<S, R>(state: &mut S, f: impl FnOnce(&mut S) -> R) -> Option<R> {
    catch_unwind(AssertUnwindSafe(|| f(state))).ok()
}

/// Events emitted by `BlitzMailView` to parent views (e.g. `ThreadView`).
pub enum BlitzViewEvent {
    /// Emitted in `AutoHeight` mode whenever the laid-out document height changes,
    /// so virtualized outer lists can re-measure this card.
    HeightChanged,
    /// The link under the pointer changed (`None`: off any link). Only web,
    /// mail and phone links (http, https, mailto, tel) are reported.
    LinkHovered(Option<String>),
    /// Right-click on such a link, at `position` (window coordinates).
    LinkMenu {
        href: String,
        position: Point<Pixels>,
    },
    /// Blitz panicked on this message: the view shows a notice instead (see
    /// `BlitzMailView::failed`), and a text view is the better choice.
    Failed,
}

/// `href` when it is worth showing (http, https, mailto, tel), else `None`.
fn shown_link(href: Option<&str>) -> Option<String> {
    let href = href?.trim();
    let scheme = href.split_once(':')?.0.to_ascii_lowercase();
    matches!(scheme.as_str(), "http" | "https" | "mailto" | "tel").then(|| href.to_string())
}

impl EventEmitter<BlitzViewEvent> for BlitzMailView {}

impl Focusable for BlitzMailView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl BlitzMailView {
    pub fn new(
        html: String,
        allow_remote_images: bool,
        sizing: BlitzSizing,
        cx: &mut Context<Self>,
    ) -> Self {
        let (rt, font_ctx, net_cache, renderer) = BlitzGlobals::get_or_init(cx);
        let net_version = Arc::new(AtomicU64::new(0));
        let pending_nav = Arc::new(Mutex::new(Vec::new()));
        let initial_size = (600, 600);
        let zoom = effective_html_zoom(cx);
        let build = |html: &str| {
            Self::build_document(
                &rt,
                &font_ctx,
                net_cache.clone(),
                html,
                allow_remote_images,
                net_version.clone(),
                pending_nav.clone(),
                initial_size,
                1.0,
                zoom,
            )
        };
        // A document Blitz panics on is replaced by an empty one, never used.
        let (doc, failed) = match catch_unwind(AssertUnwindSafe(|| build(&html))) {
            Ok(doc) => (doc, false),
            Err(_) => (build(""), true),
        };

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
                    // Not if a layout since took them in already.
                    let res = this.update(cx, |this, cx| {
                        if this.last_net_version != current {
                            this.on_network_update(cx);
                        }
                    });
                    if res.is_err() {
                        break;
                    }
                }
            }
        })
        .detach();

        Self {
            focus_handle: cx.focus_handle(),
            sizing,
            rt,
            font_ctx,
            net_cache,
            html,
            find_query: String::new(),
            find_active_match: None,
            find_mark_nodes: Vec::new(),
            allow_remote_images,
            net_version,
            last_net_version: 0,
            pending_nav,
            start_time: Instant::now(),
            doc,
            renderer,
            rendered_size: (0, 0),
            content_height_logical: 120.0,
            origin: Rc::new(Cell::new(Point::default())),
            pane_size: Size::default(),
            layout_size: initial_size,
            scale_factor: 1.0,
            zoom,
            fit: 1.0,
            min_content_css: None,
            fit_disabled: false,
            cursor_style: CursorStyle::Arrow,
            hovered_href: None,
            dirty: true,
            tiles: HashMap::new(),
            retired_images: Vec::new(),
            generation: 0,
            geometry: None,
            // Until the first prepaint says otherwise: the top of the card.
            visible: Rc::new(Cell::new((0.0, 1000.0))),
            wanted: Rc::new(Cell::new((0, 0))),
            raster_job: None,
            stats: RenderStats::default(),
            failed,
            failure_shown: false,
        }
    }

    /// Whether Blitz failed on this message (then only a notice is shown).
    pub fn failed(&self) -> bool {
        self.failed
    }

    /// The pointer moved: Blitz's hover, the cursor and the hovered link.
    fn mouse_moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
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
        let (prev_link, link) = (
            shown_link(prev_href.as_deref()),
            shown_link(self.hovered_href.as_deref()),
        );
        if link != prev_link {
            cx.emit(BlitzViewEvent::LinkHovered(link));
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

    /// Instead of the message, once Blitz failed on it: the tiles go, and
    /// the thread view hears of it (and switches to the text view).
    fn render_failed(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.failure_shown {
            self.failure_shown = true;
            self.raster_job = None;
            self.geometry = None;
            for (_, tile) in self.tiles.drain() {
                let _ = window.drop_image(tile.image);
            }
            for old in self.retired_images.drain(..) {
                let _ = window.drop_image(old);
            }
            let view = cx.entity();
            window.defer(cx, move |_window, cx| {
                view.update(cx, |_this, cx| {
                    cx.emit(BlitzViewEvent::Failed);
                    cx.emit(BlitzViewEvent::HeightChanged);
                });
            });
        }
        div()
            .w_full()
            .when(self.sizing == BlitzSizing::FillViewport, |el| el.h_full())
            .p_4()
            .bg(rgb(0xffffff))
            .text_sm()
            .text_color(rgb(0x6b7280))
            .child("This message's HTML could not be shown.")
    }

    /// `f(self)` unless Blitz already failed here; a panic in it marks the
    /// view failed (the next render shows the notice).
    fn guard<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        if self.failed {
            return None;
        }
        let out = guarded(self, f);
        if out.is_none() {
            self.failed = true;
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn build_document(
        rt: &tokio::runtime::Runtime,
        font_ctx: &FontContext,
        net_cache: NetResourceCache,
        html: &str,
        allow_remote_images: bool,
        net_version: Arc<AtomicU64>,
        pending_nav: Arc<Mutex<Vec<String>>>,
        physical_size: (u32, u32),
        scale: f32,
        zoom: f32,
    ) -> HtmlDocument {
        let _guard = rt.enter();
        let net_provider = Arc::new(EmailNetProvider::new(
            allow_remote_images,
            net_version,
            net_cache,
        ));
        let nav_provider = Arc::new(EmailNavigationProvider {
            pending: pending_nav,
        });
        let html = force_html5_parsing(html);
        let mut doc = HtmlDocument::from_html(
            &html,
            DocumentConfig {
                viewport: Some(Viewport {
                    window_size: physical_size,
                    hidpi_scale: scale,
                    color_scheme: ColorScheme::Light,
                    zoom,
                }),
                base_url: Some(BASE_URL.to_string()),
                ua_stylesheets: email_ua_stylesheets(),
                net_provider: Some(net_provider),
                navigation_provider: Some(nav_provider),
                font_ctx: Some(font_ctx.clone()),
                ..Default::default()
            },
        );
        // Apply any synchronously-replayed cached resources (and inline data:
        // URIs) immediately so the very first layout/paint already has all images.
        doc.handle_messages();
        doc
    }

    pub fn set_allow_remote_images(&mut self, allow: bool, cx: &mut Context<Self>) {
        if self
            .guard(|this| this.set_allow_remote_images_unguarded(allow, cx))
            .is_none()
        {
            cx.notify();
        }
    }

    fn set_allow_remote_images_unguarded(&mut self, allow: bool, cx: &mut Context<Self>) {
        if self.allow_remote_images == allow {
            return;
        }
        self.allow_remote_images = allow;
        let zoom = effective_html_zoom(cx) * self.fit;
        self.zoom = zoom;
        let phys_w = ((self.layout_size.0 as f32) * self.scale_factor)
            .round()
            .max(1.0) as u32;
        let phys_h = match self.sizing {
            BlitzSizing::FillViewport => ((self.layout_size.1 as f32) * self.scale_factor)
                .round()
                .max(1.0) as u32,
            BlitzSizing::AutoHeight => (AUTO_LAYOUT_VIEWPORT_H_CSS * self.scale_factor)
                .round()
                .max(1.0) as u32,
        };
        self.find_mark_nodes.clear();
        self.doc = Self::build_document(
            &self.rt,
            &self.font_ctx,
            self.net_cache.clone(),
            &self.html,
            allow,
            self.net_version.clone(),
            self.pending_nav.clone(),
            (phys_w, phys_h),
            self.scale_factor,
            zoom,
        );
        if !self.find_query.is_empty() {
            let _guard = self.rt.enter();
            self.find_mark_nodes =
                apply_dom_find_highlights(&mut self.doc, &self.find_query, self.find_active_match);
        }
        self.rendered_size = (0, 0);
        self.dirty = true;
        cx.notify();
    }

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

    pub fn stats(&self) -> RenderStats {
        RenderStats {
            kept: self.tiles.len(),
            total: self.geometry.map_or(1, |g| g.count()),
            ..self.stats
        }
    }

    /// Release GPU textures held by this view (e.g. when collapsing a message card).
    pub fn drop_cached_images(&mut self, window: &mut Window) {
        self.raster_job = None;
        for (_, tile) in self.tiles.drain() {
            let _ = window.drop_image(tile.image);
        }
        for old in self.retired_images.drain(..) {
            let _ = window.drop_image(old);
        }
        self.dirty = true;
    }

    fn on_network_update(&mut self, cx: &mut Context<Self>) {
        let _guard = self.rt.enter();
        if self.guard(|this| this.doc.handle_messages()).is_none() {
            cx.notify();
            return;
        }
        self.last_net_version = self.net_version.load(Ordering::Acquire);
        self.dirty = true;
        cx.notify();
    }

    fn update_layout_size(&mut self, size: Size<Pixels>, scale: f32, cx: &mut Context<Self>) {
        let prev_size = self.pane_size;
        self.pane_size = size;
        let logical_w = f32::from(size.width).round().max(1.0) as u32;
        let logical_h = f32::from(size.height).round().max(1.0) as u32;
        let width_changed = (f32::from(prev_size.width) - f32::from(size.width)).abs() > 0.5;
        let height_changed = (f32::from(prev_size.height) - f32::from(size.height)).abs() > 0.5;
        let scale_changed = (self.scale_factor - scale).abs() > 0.01;

        let relevant_change = match self.sizing {
            BlitzSizing::FillViewport => {
                width_changed
                    || height_changed
                    || self.layout_size != (logical_w, logical_h)
                    || scale_changed
                    || self.tiles.is_empty()
            }
            // In AutoHeight mode we control our own height, so only width/scale changes trigger relayout.
            BlitzSizing::AutoHeight => {
                width_changed
                    || self.layout_size.0 != logical_w
                    || scale_changed
                    || self.geometry.is_none()
            }
        };

        if relevant_change {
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

    fn dispatch_pointer(&mut self, data: UiEventData, cx: &mut Context<Self>) {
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

    fn copy_selection(&mut self, _: &CopySelection, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.guard(|this| this.doc.get_selected_text()).flatten()
            && !text.is_empty()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    /// `FillViewport`: draw the viewport on this thread.
    fn render_viewport_tile(&mut self, phys_w: u32, phys_h: u32) -> Option<RenderedTile> {
        let t0 = Instant::now();
        let mut scene = anyrender::recording::Scene::new();
        // The document's viewport carries the scale; 1.0 is no extra zoom.
        blitz_paint::paint_scene(&mut scene, &mut self.doc, 1.0, phys_w, phys_h, 0, 0);
        let mut renderer = self.renderer.lock().unwrap_or_else(|e| e.into_inner());
        let pixels = match rasterize_guarded(&mut renderer, &scene, phys_w, phys_h) {
            Ok(pixels) => pixels?,
            Err(()) => {
                self.failed = true;
                return None;
            }
        };
        self.stats.raster_ms = Some(t0.elapsed().as_secs_f32() * 1000.0);
        self.stats.drawn = 1;
        Some(RenderedTile {
            image: Arc::new(RenderImage::new(smallvec![Frame::new(pixels)])),
            width_px: phys_w,
            height_px: phys_h,
            generation: self.generation,
        })
    }

    /// `AutoHeight`: free tiles far from the visible part, then start drawing
    /// the missing or outdated ones near it on a background thread (the
    /// visible ones first). The drawing commands are recorded here, culled to
    /// each tile; only their rasterization moves off the UI thread.
    fn schedule_tiles(&mut self, cx: &mut Context<Self>) {
        if self
            .guard(|this| this.schedule_tiles_unguarded(cx))
            .is_none()
        {
            cx.notify();
        }
    }

    fn schedule_tiles_unguarded(&mut self, cx: &mut Context<Self>) {
        let Some(geom) = self.geometry else {
            return;
        };
        let scale = self.scale_factor;
        let visible = self.visible.get();
        let wanted = geom.tiles_for(visible, scale, OVERSCAN_TILES);
        self.wanted.set((wanted.start, wanted.end));

        let keep = geom.tiles_for(visible, scale, KEEP_TILES);
        let retired = &mut self.retired_images;
        self.tiles.retain(|ix, tile| {
            let ok = keep.contains(ix)
                && tile.width_px == geom.phys_w
                && tile.height_px == geom.tile(*ix).1;
            if !ok {
                retired.push(tile.image.clone());
            }
            ok
        });

        if self.raster_job.is_some() {
            return;
        }
        let generation = self.generation;
        let stale = |ix: &u32| {
            self.tiles
                .get(ix)
                .is_none_or(|t| t.generation != generation)
        };
        let mut todo: Vec<u32> = geom.tiles_for(visible, scale, 0).filter(stale).collect();
        if todo.is_empty() {
            todo = wanted.filter(stale).collect();
        }
        if todo.is_empty() {
            return;
        }

        let _guard = self.rt.enter();
        let t0 = Instant::now();
        let jobs: Vec<(u32, u32, anyrender::recording::Scene)> = todo
            .into_iter()
            .map(|ix| {
                let (top, h) = geom.tile(ix);
                self.doc.set_viewport_scroll(DomPoint {
                    x: 0.0,
                    y: top as f64 / geom.total_scale as f64,
                });
                let mut scene = anyrender::recording::Scene::new();
                // The document's viewport carries the scale; 1.0 is no extra zoom.
                blitz_paint::paint_scene(&mut scene, &mut self.doc, 1.0, geom.phys_w, h, 0, 0);
                (ix, h, scene)
            })
            .collect();
        // Back to the top so hit-testing coordinates match the un-scrolled card.
        self.doc.set_viewport_scroll(DomPoint { x: 0.0, y: 0.0 });
        let record_ms = t0.elapsed().as_secs_f32() * 1000.0;

        let renderer = self.renderer.clone();
        let phys_w = geom.phys_w;
        self.raster_job = Some(cx.spawn(async move |this, cx| {
            let drawn = cx
                .background_executor()
                .spawn(async move {
                    let mut renderer = renderer.lock().unwrap_or_else(|e| e.into_inner());
                    let t0 = Instant::now();
                    let mut panicked = false;
                    let mut drawn = Vec::new();
                    for (ix, h, scene) in jobs {
                        match rasterize_guarded(&mut renderer, &scene, phys_w, h) {
                            Ok(Some(pixels)) => drawn.push((ix, h, pixels)),
                            Ok(None) => {}
                            Err(()) => {
                                panicked = true;
                                break;
                            }
                        }
                    }
                    (drawn, t0.elapsed().as_secs_f32() * 1000.0, panicked)
                })
                .await;
            let (drawn, raster_ms, panicked) = drawn;
            let _ = this.update(cx, |this, cx| {
                this.raster_job = None;
                if panicked {
                    this.failed = true;
                    cx.notify();
                    return;
                }
                this.stats.record_ms = record_ms;
                this.stats.raster_ms = Some(raster_ms);
                this.stats.drawn = drawn.len();
                // Drawn for an older width or scale: useless.
                if this.geometry.is_some_and(|g| g.phys_w == phys_w) {
                    for (ix, h, pixels) in drawn {
                        let tile = RenderedTile {
                            image: Arc::new(RenderImage::new(smallvec![Frame::new(pixels)])),
                            width_px: phys_w,
                            height_px: h,
                            generation,
                        };
                        if let Some(old) = this.tiles.insert(ix, tile) {
                            this.retired_images.push(old.image);
                        }
                    }
                }
                cx.notify();
            });
        }));
    }

    /// The scale-down that fits the email's known minimum width into a pane
    /// `logical_w` wide at `base_zoom` (1 while it fits or is unknown).
    fn fit_for(&self, logical_w: f32, base_zoom: f32) -> f32 {
        if self.fit_disabled {
            return 1.0;
        }
        fit_factor(logical_w / base_zoom.max(0.1), self.min_content_css)
    }

    /// Style and lay out the document, with the table-layout rescue.
    fn layout_document(&mut self, now: Timestamp) {
        self.doc.resolve_frame(now);
        // Work around blitz-dom 0.3.0-beta.7 silently dropping non-`table-cell` /
        // non-`table-row` children inside tables (common in Alertmanager, Mailgun,
        // and responsive email templates that put `display: block !important` on `<td>`).
        for _ in 0..2 {
            if rescue_blitz_table_layout(&mut self.doc) {
                // Temporarily disable incremental layout for this re-resolve so Blitz
                // reconstructs the box tree for all descendants whose damage flags
                // were cleared when the parent cell was initially skipped by table.rs.
                self.doc.set_incremental_layout(false);
                self.doc.resolve_frame(now);
                self.doc.set_incremental_layout(true);
            } else {
                break;
            }
        }
    }

    fn ensure_rendered(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // Free previously retired GPU textures now that we have a `&mut Window`.
        for old in self.retired_images.drain(..) {
            let _ = window.drop_image(old);
        }

        // Wait until GPUI layout has measured real pane width so we never flash a stretched placeholder.
        let logical_w = f32::from(self.pane_size.width);
        let logical_h = f32::from(self.pane_size.height);
        if logical_w < 1.0 || (self.sizing == BlitzSizing::FillViewport && logical_h < 1.0) {
            return false;
        }

        let scale = window.scale_factor().max(1.0);
        let base_zoom = effective_html_zoom(cx);
        self.fit = self.fit_for(logical_w, base_zoom);
        let mut zoom = base_zoom * self.fit;
        let scale_changed = (self.scale_factor - scale).abs() > 0.01;
        let zoom_changed = (self.zoom - zoom).abs() > 0.005;
        self.scale_factor = scale;
        self.zoom = zoom;
        let phys_w = (logical_w * scale).round().max(1.0) as u32;
        let viewport_phys_h = match self.sizing {
            BlitzSizing::FillViewport => (logical_h * scale).round().max(1.0) as u32,
            BlitzSizing::AutoHeight => (AUTO_LAYOUT_VIEWPORT_H_CSS * scale).round().max(1.0) as u32,
        };

        let _guard = self.rt.enter();
        self.doc.handle_messages();

        let current_net = self.net_version.load(Ordering::Acquire);
        if current_net != self.last_net_version {
            self.last_net_version = current_net;
            self.dirty = true;
        }

        if self.rendered_size != (phys_w, viewport_phys_h) || scale_changed || zoom_changed {
            self.doc.set_viewport(Viewport {
                window_size: (phys_w, viewport_phys_h),
                hidpi_scale: scale,
                color_scheme: ColorScheme::Light,
                zoom,
            });
            self.rendered_size = (phys_w, viewport_phys_h);
            self.dirty = true;
        }

        let laid_out = match self.sizing {
            BlitzSizing::FillViewport => !self.tiles.is_empty(),
            BlitzSizing::AutoHeight => self.geometry.is_some(),
        };
        if !self.dirty && !self.doc.has_changes() && laid_out {
            if self.sizing == BlitzSizing::AutoHeight {
                self.schedule_tiles(cx);
            }
            return false;
        }

        let now = self.now_timestamp();
        let layout_t0 = Instant::now();
        self.layout_document(now);
        // An email wider than the pane (fixed-width cells that can't shrink)
        // is scaled down to fit, like a phone mail app, rather than clipped.
        // Usually `fit_for` already knew its width; a pass or two settles a
        // new or changed one (a smaller zoom can switch its media queries).
        // A sliver past the edge is clipped rather than scaling the email.
        // And when scaling down leaves the overflow as wide as it was, it
        // follows the edge and no scale fits it: back to full size, for good.
        let mut prev_overflow: Option<f32> = None;
        for pass in 0..=FIT_PASSES {
            let viewport_css = logical_w / zoom;
            let content_css = measure_content_width_css(&self.doc);
            let overflow = content_css - viewport_css;
            if overflow <= OVERFLOW_SLACK_CSS {
                break;
            }
            if prev_overflow.is_some_and(|prev| !scaling_helped(prev, overflow)) {
                self.fit_disabled = true;
                self.min_content_css = None;
                self.fit = 1.0;
                zoom = base_zoom;
                self.zoom = zoom;
                self.doc.set_viewport(Viewport {
                    window_size: (phys_w, viewport_phys_h),
                    hidpi_scale: scale,
                    color_scheme: ColorScheme::Light,
                    zoom,
                });
                self.layout_document(now);
                break;
            }
            if pass == FIT_PASSES || self.fit_disabled {
                break;
            }
            prev_overflow = Some(overflow);
            self.min_content_css = Some(content_css);
            let fit = self.fit_for(logical_w, base_zoom);
            if (fit - self.fit).abs() < 0.005 {
                break; // At `MIN_FIT`: the rest is clipped.
            }
            self.fit = fit;
            zoom = base_zoom * fit;
            self.zoom = zoom;
            self.doc.set_viewport(Viewport {
                window_size: (phys_w, viewport_phys_h),
                hidpi_scale: scale,
                color_scheme: ColorScheme::Light,
                zoom,
            });
            self.layout_document(now);
        }
        let total_scale = scale * zoom;
        // Clear Blitz's DOM change flag after resolving so subsequent scroll/hover frames
        // don't re-rasterize unchanged tiles on the CPU.
        self.doc.clear_changes();

        self.stats.layout_ms = Some(layout_t0.elapsed().as_secs_f32() * 1000.0);
        self.generation += 1;
        let mut height_changed = false;
        match self.sizing {
            BlitzSizing::FillViewport => {
                if let Some(tile) = self.render_viewport_tile(phys_w, viewport_phys_h)
                    && let Some(old) = self.tiles.insert(0, tile)
                {
                    self.retired_images.push(old.image);
                }
            }
            BlitzSizing::AutoHeight => {
                let prev_h = self.content_height_logical;
                let content_h_css = measure_content_height_css(&self.doc);
                let content_h_logical = (content_h_css * zoom)
                    .ceil()
                    .clamp(40.0, MAX_CONTENT_HEIGHT);
                self.content_height_logical = content_h_logical;
                height_changed = (content_h_logical - prev_h).abs() > 0.5;
                self.geometry = Some(TileGeometry {
                    phys_w,
                    total_phys_h: (content_h_logical * scale).round().max(1.0) as u32,
                    total_scale,
                });
                // The tiles on screen stay until their redraws replace them.
                self.dirty = false;
                self.schedule_tiles(cx);
            }
        }

        self.dirty = false;
        height_changed
    }
}

/// Unwrap all previously inserted `<mark class="gpui-find">` elements in place
/// and coalesce adjacent text nodes back into single text nodes so subsequent
/// queries match seamlessly across the original unbroken text.
fn clear_dom_find_highlights(doc: &mut HtmlDocument, mark_nodes: &mut Vec<NodeId>) {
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
fn update_active_mark_class(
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
fn apply_dom_find_highlights(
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

/// Rasterize `scene` at `w` × `h` physical px into an opaque BGRA image (as
/// GPUI's `RenderImage` wants), composited over white.
/// `rasterize`, `Err` if it panicked; the renderer, shared by all views, is
/// then replaced, as its state is unknown.
fn rasterize_guarded(
    renderer: &mut VelloCpuImageRenderer,
    scene: &anyrender::recording::Scene,
    w: u32,
    h: u32,
) -> Result<Option<RgbaImage>, ()> {
    guarded(renderer, |r| rasterize(r, scene, w, h)).ok_or_else(|| {
        *renderer = VelloCpuImageRenderer::new(600, 600);
    })
}

fn rasterize(
    renderer: &mut VelloCpuImageRenderer,
    scene: &anyrender::recording::Scene,
    w: u32,
    h: u32,
) -> Option<RgbaImage> {
    renderer.resize(w, h);
    // Critical: VelloCpuImageRenderer::render_to_vec does not clear prior draw commands;
    // without reset(), each repaint stacks on top of the previous frame and crushes AA edges.
    renderer.reset();
    let mut buf = Vec::with_capacity(w as usize * h as usize * 4);
    renderer.render_to_vec(
        |painter| scene.replay(painter, Default::default()),
        &mut buf,
    );
    // Composite premultiplied RGBA over opaque white and convert to BGRA in place.
    for px in buf.as_chunks_mut::<4>().0 {
        let [r, g, b, a] = [px[0], px[1], px[2], px[3]];
        let inv_a = 255 - a;
        px[0] = b.saturating_add(inv_a);
        px[1] = g.saturating_add(inv_a);
        px[2] = r.saturating_add(inv_a);
        px[3] = 255;
    }
    RgbaImage::from_raw(w, h, buf)
}

fn email_ua_stylesheets() -> Vec<UserAgentStylesheet> {
    static EMAIL_HTML5_UA: std::sync::LazyLock<UserAgentStylesheet> =
        std::sync::LazyLock::new(|| {
            // Standard HTML5 §15.3.9 / §15.3.10 presentational float and centering
            // rules missing from blitz-dom 0.3.0-beta.7's default UA sheet (newsletter
            // wrappers are `<table width="640" align="center">`). Keeping them in the
            // UA origin lets responsive author CSS (`float: none !important`) win.
            UserAgentStylesheet::parse(
                r#"
                /* Mail that names no font: sans-serif, as mail clients show
                   it (Blitz's default, like a browser's, is serif). */
                html { font-family: sans-serif; }
                table[align="left" i]  { float: left; }
                table[align="right" i] { float: right; }
                table[align="center" i] { margin-left: auto; margin-right: auto; }
                /* Images no wider than their box, as mail clients show
                   them: an Outlook card puts a 220px photo in a 175px cell. */
                img { max-width: 100%; }
                img[align="left" i]    { float: left; }
                img[align="right" i]   { float: right; }
                /* Find in thread, as in notmuch-tauri. inline-block: Blitz
                   paints an inline element's background only, without the
                   rounded corners and the ring. */
                mark.gpui-find {
                    display: inline-block !important;
                    background-color: #ffe066 !important;
                    color: #000000 !important;
                    border-radius: 2px;
                    box-shadow: 0 0 0 1px #e0b800 !important;
                }
                mark.gpui-find-cur {
                    background-color: #ff9632 !important;
                    color: #000000 !important;
                    box-shadow: 0 0 0 2px #e06c00 !important;
                }
                "#,
            )
        });
    vec![UserAgentStylesheet::default_sheet(), EMAIL_HTML5_UA.clone()]
}

fn effective_html_zoom(cx: &App) -> f32 {
    let app_zoom = AppZoom::factor(cx);
    let html_zoom = cx
        .try_global::<AppConfig>()
        .map(|c| c.html_zoom)
        .unwrap_or(1.0);
    (app_zoom * html_zoom).clamp(0.4, 4.0)
}

/// Prevent `blitz-html`'s XHTML sniffer from parsing `text/html` emails with
/// `xml5ever`.
///
/// Many email templates (Alertmanager, Mailgun, Exchange, SendGrid) include a
/// legacy `<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 ...">` or
/// `<html xmlns="http://www.w3.org/1999/xhtml">` preamble while still using
/// HTML void elements like `<br>`, `<meta>`, `<img>`, and `<hr>` without `/>`.
/// Real browsers always parse `text/html` as HTML5; `xml5ever` treats `<br>` as
/// an unclosed container and swallows every following line inside it.
fn force_html5_parsing(html: &str) -> std::borrow::Cow<'_, str> {
    let trimmed = html.trim_start_matches('\u{feff}').trim_start();
    let starts_xml = trimmed.starts_with("<?xml");
    let starts_xhtml_doctype = trimmed
        .get(..9)
        .is_some_and(|p| p.eq_ignore_ascii_case("<!doctype"))
        && trimmed
            .lines()
            .next()
            .is_some_and(|line| line.to_ascii_lowercase().contains("xhtml"));
    let starts_xhtml_root = trimmed
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("<html"))
        && trimmed.find('>').is_some_and(|end| {
            let tag = &trimmed[..end];
            tag.contains("xmlns=\"http://www.w3.org/1999/xhtml\"")
                || tag.contains("xmlns='http://www.w3.org/1999/xhtml'")
        });

    if !starts_xml && !starts_xhtml_doctype && !starts_xhtml_root {
        return std::borrow::Cow::Borrowed(html);
    }

    let mut rest = trimmed;
    if rest.starts_with("<?xml")
        && let Some(end) = rest.find("?>")
    {
        rest = rest[end + 2..].trim_start();
    }
    if rest
        .get(..9)
        .is_some_and(|p| p.eq_ignore_ascii_case("<!doctype"))
        && let Some(end) = rest.find('>')
    {
        rest = rest[end + 1..].trim_start();
    }

    // Putting `<!DOCTYPE html>\n` on its own first line bypasses all three of
    // `blitz-html`'s XHTML checks and forces `html5ever` standards-mode parsing
    // while preserving every attribute on `<html>`, `<head>`, and `<body>`.
    let mut out = String::with_capacity("<!DOCTYPE html>\n".len() + rest.len());
    out.push_str("<!DOCTYPE html>\n");
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

/// Smallest scale-down of an email this wide (CSS px) to fit `viewport_css`.
const MIN_FIT: f32 = 0.5;
/// Layouts allowed after the first to settle the fit.
const FIT_PASSES: usize = 2;
/// Overflow (CSS px) clipped instead of scaled away: a logo a few px wider
/// than its cell shouldn't shrink the whole email.
const OVERFLOW_SLACK_CSS: f32 = 24.0;

/// Whether scaling down shrank an overflow (CSS px, before and after) the
/// way fixed-width content does. One that follows the pane's edge stays
/// about as wide however far the email is scaled.
fn scaling_helped(before: f32, after: f32) -> bool {
    after < before * 0.75
}

/// The zoom factor (`MIN_FIT..=1`) that fits `min_content_css` into
/// `viewport_css` (CSS px at the unscaled zoom).
fn fit_factor(viewport_css: f32, min_content_css: Option<f32>) -> f32 {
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
fn measure_content_width_css(doc: &HtmlDocument) -> f32 {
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

fn measure_content_height_css(doc: &HtmlDocument) -> f32 {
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
fn rescue_blitz_table_layout(doc: &mut HtmlDocument) -> bool {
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
const GENERIC_FAMILIES: &[&str] = &[
    "serif",
    "sans-serif",
    "monospace",
    "cursive",
    "fantasy",
    "system-ui",
    "ui-serif",
    "ui-sans-serif",
    "ui-monospace",
    "ui-rounded",
    "emoji",
    "math",
    "fangsong",
];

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

impl Render for BlitzMailView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let height_changed = self
            .guard(|this| this.ensure_rendered(window, cx))
            .unwrap_or(false);
        if self.failed {
            return self.render_failed(window, cx).into_any_element();
        }
        let view = cx.entity();
        if height_changed {
            let emit_view = view.clone();
            window.defer(cx, move |_window, cx| {
                emit_view.update(cx, |_this, cx| cx.emit(BlitzViewEvent::HeightChanged));
            });
        }
        let origin_cell = self.origin.clone();
        let scale = window.scale_factor().max(1.0);
        let (visible_cell, wanted_cell) = (self.visible.clone(), self.wanted.clone());
        let geometry = self.geometry;
        let hovered_href = self.hovered_href.clone();
        let sizing = self.sizing;

        let mut root = div()
            .id("blitz-scroll-area")
            .track_focus(&self.focus_handle)
            .key_context("BlitzMailView")
            .on_action(cx.listener(Self::copy_selection))
            .cursor(self.cursor_style)
            .relative()
            .w_full()
            .overflow_hidden()
            .bg(rgb(0xffffff));

        root = match sizing {
            BlitzSizing::FillViewport => {
                root.h_full()
                    .on_scroll(cx.listener(|this, event: &ScrollEvent, _window, cx| {
                        let delta = event.delta.pixel_delta(px(36.0));
                        let zoom = f64::from(this.zoom.max(0.1));
                        let dx = f64::from(f32::from(delta.x)) / zoom;
                        let dy = f64::from(f32::from(delta.y)) / zoom;
                        let _guard = this.rt.enter();
                        match this.guard(|this| this.doc.scroll_viewport_by_has_changed(dx, dy)) {
                            Some(false) => {}
                            Some(true) | None => {
                                this.dirty = true;
                                cx.notify();
                            }
                        }
                    }))
            }
            BlitzSizing::AutoHeight => root.h(px(self.content_height_logical)),
        };

        // Tiles at their place; missing ones (still drawing) show the white background.
        let mut tile_stack = div().relative().w_full().h_full();
        for (ix, tile) in &self.tiles {
            tile_stack = tile_stack.child(
                img(tile.image.clone())
                    .absolute()
                    .left_0()
                    .top(px((ix * MAX_TILE_HEIGHT_PX) as f32 / scale))
                    .w(px(tile.width_px as f32 / scale))
                    .h(px(tile.height_px as f32 / scale)),
            );
        }

        root.on_hover(cx.listener(|this, hovered: &bool, _window, cx| {
            if !*hovered && (this.hovered_href.is_some() || this.cursor_style != CursorStyle::Arrow)
            {
                if shown_link(this.hovered_href.as_deref()).is_some() {
                    cx.emit(BlitzViewEvent::LinkHovered(None));
                }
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
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                // On a link: its menu. Elsewhere the click goes on (message menu…).
                if let Some(href) = shown_link(this.hovered_href.as_deref()) {
                    cx.stop_propagation();
                    cx.emit(BlitzViewEvent::LinkMenu {
                        href,
                        position: event.position,
                    });
                }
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
            if this.guard(|this| this.mouse_moved(event, cx)).is_none() {
                cx.notify();
            }
        }))
        .child(
            canvas(
                move |bounds, window, cx| {
                    // Always keep origin fresh for hit-testing with zero redraw/entity overhead.
                    origin_cell.set(bounds.origin);

                    let prev = view.read(cx);
                    let width_changed =
                        (f32::from(prev.pane_size.width) - f32::from(bounds.size.width)).abs()
                            > 0.5;
                    let height_changed = sizing == BlitzSizing::FillViewport
                        && (f32::from(prev.pane_size.height) - f32::from(bounds.size.height)).abs()
                            > 0.5;
                    let scale_changed = (prev.scale_factor - scale).abs() > 0.01;
                    let laid_out = match sizing {
                        BlitzSizing::FillViewport => !prev.tiles.is_empty(),
                        BlitzSizing::AutoHeight => prev.geometry.is_some(),
                    };
                    let needs_update =
                        width_changed || height_changed || scale_changed || !laid_out;

                    // AutoHeight: the rows on screen (the list clips its items).
                    if let Some(geom) = geometry.filter(|_| sizing == BlitzSizing::AutoHeight) {
                        let mask = window.content_mask().bounds;
                        let lo = f32::from(mask.top() - bounds.top()).max(0.0);
                        let hi = f32::from(mask.bottom() - bounds.top())
                            .min(f32::from(bounds.size.height));
                        visible_cell.set((lo, hi));
                        let wanted = geom.tiles_for((lo, hi), scale, OVERSCAN_TILES);
                        if (wanted.start, wanted.end) != wanted_cell.get() && !needs_update {
                            wanted_cell.set((wanted.start, wanted.end));
                            let view = view.clone();
                            window.defer(cx, move |_window, cx| {
                                view.update(cx, |this, cx| {
                                    this.schedule_tiles(cx);
                                    cx.notify();
                                });
                            });
                        }
                    }

                    if needs_update {
                        let view = view.clone();
                        let size = bounds.size;
                        // Defer past the current prepaint pass so cx.notify() immediately
                        // schedules the next frame instead of waiting for user input.
                        window.defer(cx, move |_window, cx| {
                            view.update(cx, |this, cx| {
                                this.update_layout_size(size, scale, cx);
                            });
                        });
                    }
                },
                |_, _, _, _| {},
            )
            .absolute()
            .size_full(),
        )
        .child(tile_stack)
        // A thread shows the link in its status bar; a standalone view here.
        .when_some(
            hovered_href.filter(|_| sizing == BlitzSizing::FillViewport),
            |el, href| {
                el.child(
                    div()
                        .absolute()
                        .left_2()
                        .bottom_2()
                        .max_w(rems(32.5))
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .bg(rgba(0x111827dd))
                        .text_color(rgb(0xf9fafb))
                        .text_xs()
                        .truncate()
                        .child(href),
                )
            },
        )
        .into_any_element()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn a_panic_in_guarded_code_is_none_and_keeps_what_was_done() {
        let mut n = 0;
        assert_eq!(
            guarded(&mut n, |n| {
                *n += 1;
                *n
            }),
            Some(1)
        );
        assert_eq!(
            guarded(&mut n, |n| {
                *n += 1;
                if *n > 1 {
                    panic!("blitz failed");
                }
                *n
            }),
            None
        );
        assert_eq!(n, 2, "the state is left as the panic found it");
    }

    #[::core::prelude::v1::test]
    fn fit_factor_scales_down_only_what_overflows() {
        assert_eq!(fit_factor(400.0, None), 1.0, "unknown width: as is");
        assert_eq!(fit_factor(400.0, Some(380.0)), 1.0, "fits: as is");
        assert_eq!(fit_factor(300.0, Some(600.0)), 0.5);
        assert!((fit_factor(400.0, Some(500.0)) - 0.8).abs() < 1e-6);
        assert_eq!(
            fit_factor(100.0, Some(1000.0)),
            MIN_FIT,
            "never smaller than MIN_FIT"
        );
    }

    #[::core::prelude::v1::test]
    fn an_overflow_that_follows_the_edge_is_not_scaled_away() {
        // Bitbucket's footer: a logo wider than its right-aligned 100px cell.
        // Blitz keeps the cell at 100px, so the logo pokes past the pane's
        // edge by the same amount however the email is scaled. (Images now
        // shrink to their cell: an inline-block box stands in for the logo.)
        let footer = |logo: u32| {
            format!(
                r#"<!DOCTYPE html><html><body style="margin:0"><table width="100%" style="width:100%"><tr>
<td>Unwatch this pull request to stop receiving email updates.</td>
<td width="100" align="right" style="width:100px;text-align:right"><span style="display:inline-block;width:{logo}px;height:18px"></span></td>
</tr></table></body></html>"#
            )
        };
        let overflow_at = |html: &str, zoom: f32| {
            let mut doc = HtmlDocument::from_html(
                html,
                DocumentConfig {
                    viewport: Some(Viewport {
                        window_size: (900, 600),
                        hidpi_scale: 1.0,
                        color_scheme: ColorScheme::Light,
                        zoom,
                    }),
                    ua_stylesheets: email_ua_stylesheets(),
                    ..Default::default()
                },
            );
            doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));
            measure_content_width_css(&doc) - 900.0 / zoom
        };

        // The real one is a sliver: clipped, never a reason to scale.
        let real = overflow_at(&footer(126), 1.0);
        assert!(real > 1.0 && real <= OVERFLOW_SLACK_CSS, "{real}");

        // A wider one overflows as much at any scale: scaling gives up.
        let wide = footer(300);
        let (before, after) = (overflow_at(&wide, 1.0), overflow_at(&wide, 0.8));
        assert!(before > OVERFLOW_SLACK_CSS, "{before}");
        assert!(!scaling_helped(before, after), "{before} -> {after}");
    }

    #[::core::prelude::v1::test]
    fn fixed_width_cells_fit_after_scaling_down() {
        // A newsletter footer: ten 35px icon cells with 5px padding each side
        // can't shrink below 450px, whatever the media queries do. Nested in
        // a 100% table, as there, where Blitz's overflow rect misses it.
        let cells = r#"<td width="35" style="padding:0 5px">&nbsp;</td>"#.repeat(10);
        let html = format!(
            r#"<!DOCTYPE html><html><body style="margin:0"><p>Text that wraps.</p>
<table width="100%" cellpadding="0" cellspacing="0"><tr><td>
<table cellpadding="0" cellspacing="0"><tr>{cells}</tr></table>
</td></tr></table></body></html>"#
        );
        let viewport = |zoom: f32| Viewport {
            window_size: (300, 600),
            hidpi_scale: 1.0,
            color_scheme: ColorScheme::Light,
            zoom,
        };
        let mut doc = HtmlDocument::from_html(
            &html,
            DocumentConfig {
                viewport: Some(viewport(1.0)),
                ua_stylesheets: email_ua_stylesheets(),
                ..Default::default()
            },
        );
        doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));
        let wide = measure_content_width_css(&doc);
        assert!(
            (wide - 450.0).abs() < 1.0,
            "overflows the 300px pane: {wide}"
        );

        let fit = fit_factor(300.0, Some(wide));
        assert!((fit - 300.0 / 450.0).abs() < 0.01, "{fit}");
        doc.set_viewport(viewport(fit));
        doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));
        let after = measure_content_width_css(&doc) - 300.0 / fit;
        assert!(after <= 1.0, "fits once scaled");
        assert!(scaling_helped(wide - 300.0, after));
    }

    #[::core::prelude::v1::test]
    fn spacer_cells_size_heroes_by_the_table_width() {
        // MJML's hero: the empty cell's padding gives the row its height, the
        // other cell shows a `cover` background over the whole width.
        let html = r#"<!DOCTYPE html><html><body style="margin:0">
<div style="margin:0 auto;max-width:600px"><table id="t" cellpadding="0" cellspacing="0" style="width:100%"><tr style="vertical-align:top">
<td id="sp" style="width:0.01%;padding-bottom:70%;mso-padding-bottom-alt:0;"> </td>
<td id="hero" style="padding:0;vertical-align:top"><div style="padding:24px">Logo</div></td>
</tr></table></div></body></html>"#;
        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport {
                    window_size: (900, 600),
                    hidpi_scale: 1.0,
                    color_scheme: ColorScheme::Light,
                    zoom: 1.0,
                }),
                ua_stylesheets: email_ua_stylesheets(),
                ..Default::default()
            },
        );
        // As `ensure_rendered` does.
        let layout = |doc: &mut HtmlDocument| {
            doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));
            for _ in 0..2 {
                if !rescue_blitz_table_layout(doc) {
                    break;
                }
                doc.set_incremental_layout(false);
                doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));
                doc.set_incremental_layout(true);
            }
        };
        let size = |doc: &HtmlDocument, sel: &str| {
            let id = doc.query_selector(sel).unwrap().unwrap();
            let l = doc.get_node(id).unwrap().final_layout();
            (l.size.width, l.size.height)
        };

        layout(&mut doc);
        assert_eq!(size(&doc, "#sp").0, 0.0, "the spacer takes no width");
        assert_eq!(
            size(&doc, "#hero"),
            (600.0, 420.0),
            "70% of the table's 600px"
        );
        assert!(!rescue_blitz_table_layout(&mut doc), "settled");

        // Narrower: the height follows the new width.
        doc.set_viewport(Viewport {
            window_size: (400, 600),
            hidpi_scale: 1.0,
            color_scheme: ColorScheme::Light,
            zoom: 1.0,
        });
        layout(&mut doc);
        assert_eq!(size(&doc, "#hero"), (400.0, 280.0));
    }

    #[::core::prelude::v1::test]
    fn cached_replays_ask_for_a_repaint() {
        struct Got(Arc<AtomicU64>);
        impl NetHandler for Got {
            fn bytes(self: Box<Self>, _url: String, _bytes: Bytes) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
            fn error(self: Box<Self>, _url: String, _error: String) {}
        }
        let url = "https://x.test/hero.png";
        let cache = NetResourceCache::default();
        cache
            .lock()
            .unwrap()
            .insert(url.into(), (url.into(), Bytes::from_static(b"png")));
        let version = Arc::new(AtomicU64::new(0));
        let got = Arc::new(AtomicU64::new(0));
        let _rt = tokio::runtime::Runtime::new().unwrap();
        let _guard = _rt.enter();
        let net = EmailNetProvider::new(true, version.clone(), cache);
        net.fetch(
            0,
            Request::get(url.parse().unwrap()),
            Box::new(Got(got.clone())),
        );
        assert_eq!(got.load(Ordering::Relaxed), 1, "served from the cache");
        assert_eq!(
            version.load(Ordering::Relaxed),
            1,
            "and a repaint asked for"
        );
    }

    #[::core::prelude::v1::test]
    fn only_web_mail_and_phone_links_are_shown() {
        assert_eq!(
            shown_link(Some(" https://x.org/a ")).as_deref(),
            Some("https://x.org/a")
        );
        assert_eq!(
            shown_link(Some("MAILTO:a@b.c")).as_deref(),
            Some("MAILTO:a@b.c")
        );
        assert_eq!(shown_link(Some("tel:+1555")).as_deref(), Some("tel:+1555"));
        assert_eq!(shown_link(Some("#top")), None);
        assert_eq!(shown_link(Some("javascript:void(0)")), None);
        assert_eq!(shown_link(Some("cid:part1")), None);
        assert_eq!(shown_link(None), None);
    }

    #[::core::prelude::v1::test]
    fn rescues_display_block_table_cells_without_unhiding_display_none() {
        // Mirrors Alertmanager / Mailgun transactional templates: outer <td> has
        // `display: block !important`, and its height comes from a nested inner
        // <table> (no explicit height on the wrapper <div>), exercising both
        // table-cell rescue and full-subtree box reconstruction.
        let html = r#"<!DOCTYPE html>
<html>
<body style="margin: 0; padding: 0;">
<table style="width: 100%; margin: 0;">
  <tr>
    <td></td>
    <td id="content-cell" width="600" style="display: block !important; max-width: 600px !important; width: 100% !important; margin: 0 auto;">
      <div>
        <table width="100%">
          <tr><td style="padding: 20px;">1 alert for ProbeDown</td></tr>
          <tr><td style="padding: 20px;">Labels<br/>alertname = ProbeDown<br/>severity = critical</td></tr>
        </table>
      </div>
    </td>
    <td id="hidden-cell" style="display: none;">hidden preheader</td>
    <td></td>
  </tr>
</table>
</body>
</html>"#;

        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport {
                    window_size: (900, 800),
                    hidpi_scale: 1.0,
                    color_scheme: ColorScheme::Light,
                    zoom: 1.0,
                }),
                ua_stylesheets: vec![UserAgentStylesheet::default_sheet()],
                ..Default::default()
            },
        );
        let now = Timestamp::from_duration(Duration::ZERO);
        doc.resolve_frame(now);

        // Before rescue, blitz-dom drops the `display: block !important` <td> completely.
        let before_h = measure_content_height_css(&doc);
        assert!(
            before_h <= 48.0,
            "expected unrescued height to collapse, got {before_h}"
        );

        assert!(rescue_blitz_table_layout(&mut doc));
        doc.set_incremental_layout(false);
        doc.resolve_frame(now);
        doc.set_incremental_layout(true);

        // After rescue + full box-tree rebuild, the nested inner table lays out normally.
        let after_h = measure_content_height_css(&doc);
        assert!(
            after_h >= 120.0,
            "expected rescued nested-table height >= 120px, got {after_h}"
        );

        // Second pass should be a no-op, and the hidden cell must stay `display: none`.
        assert!(!rescue_blitz_table_layout(&mut doc));
        let hidden_id = doc
            .query_selector("#hidden-cell")
            .expect("valid selector")
            .expect("#hidden-cell exists");
        assert_eq!(doc.resolved_style_value(hidden_id, "display"), "none");
    }

    #[::core::prelude::v1::test]
    fn forces_html5_parsing_for_xhtml_doctype_emails_with_void_br_tags() {
        let xhtml_email = r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Transitional//EN" "http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd"><html xmlns="http://www.w3.org/1999/xhtml">
<body>
<p id="caution" style="color:red;"><small>---- <br>
<em>Caution: external email</em><br>
----</small></p>
<div id="labels"><strong>Labels</strong><br>
alertname = LiveKitManagerDown<br>
severity = critical<br>
</div>
</body>
</html>"#;

        // Normal HTML5 documents are borrowed without allocating.
        let plain_html5 = "<!DOCTYPE html>\n<html><body>Hello<br>world</body></html>";
        assert!(matches!(
            force_html5_parsing(plain_html5),
            std::borrow::Cow::Borrowed(_)
        ));

        // XHTML doctype / xmlns / <?xml?> preambles are normalized to HTML5.
        let forced = force_html5_parsing(xhtml_email);
        assert!(matches!(forced, std::borrow::Cow::Owned(_)));
        assert!(forced.starts_with("<!DOCTYPE html>\n<html xmlns="));

        let mut doc = HtmlDocument::from_html(
            &forced,
            DocumentConfig {
                viewport: Some(Viewport {
                    window_size: (800, 600),
                    hidpi_scale: 1.0,
                    color_scheme: ColorScheme::Light,
                    zoom: 1.0,
                }),
                ua_stylesheets: vec![UserAgentStylesheet::default_sheet()],
                ..Default::default()
            },
        );
        doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));

        for (sel, expected_substr) in [
            ("#caution", "Caution: external email"),
            ("#labels", "alertname = LiveKitManagerDown"),
            ("#labels", "severity = critical"),
        ] {
            let id = doc.query_selector(sel).unwrap().unwrap();
            let text = doc
                .get_node(id)
                .and_then(|n| n.element_data())
                .and_then(|e| e.inline_layout_data.as_deref())
                .map(|il| il.text.as_str())
                .unwrap_or("");
            assert!(
                text.contains(expected_substr),
                "expected `{sel}` inline text to contain `{expected_substr}`, got `{text:?}`"
            );
        }
    }

    #[::core::prelude::v1::test]
    fn expands_fixed_height_table_cells_whose_content_overflows() {
        // Mirrors MailerLite newsletter cards: `<td height="100">` wraps a nested
        // table whose wrapped headline is taller than 100px. Per CSS 2.1 §17.5.3,
        // table-cell `height` is a minimum, so the cell must grow rather than let
        // a following white separator table paint over the bottom line.
        let html = r#"<!DOCTYPE html>
<html>
<body style="margin: 0;">
<table width="267" style="width: 267px;">
  <tr>
    <td id="card-cell" height="100" valign="top">
      <table width="100%">
        <tr><td style="font-size: 14px; line-height: 150%;">CATEGORY</td></tr>
        <tr><td height="10"></td></tr>
        <tr><td style="font-size: 18px; line-height: 150%; font-weight: 700;">
          Антикорупционният фонд откри данни за нагласени търгове за мантинели за 108 млн. евро
        </td></tr>
      </table>
    </td>
  </tr>
</table>
</body>
</html>"#;

        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport {
                    window_size: (800, 600),
                    hidpi_scale: 1.0,
                    color_scheme: ColorScheme::Light,
                    zoom: 1.0,
                }),
                ua_stylesheets: vec![UserAgentStylesheet::default_sheet()],
                ..Default::default()
            },
        );
        let now = Timestamp::from_duration(Duration::ZERO);
        doc.resolve_frame(now);

        let cell_id = doc.query_selector("#card-cell").unwrap().unwrap();
        let before_h = doc.get_node(cell_id).unwrap().final_layout().size.height;
        assert!(
            before_h <= 105.0,
            "expected blitz-dom to clamp cell height to ~100px before rescue, got {before_h}"
        );

        assert!(rescue_blitz_table_layout(&mut doc));
        doc.set_incremental_layout(false);
        doc.resolve_frame(now);
        doc.set_incremental_layout(true);

        let after_h = doc.get_node(cell_id).unwrap().final_layout().size.height;
        assert!(
            after_h > 130.0,
            "expected rescued cell to grow to fit wrapped title (>130px), got {after_h}"
        );
        // Second pass should be a no-op once the cell fits its content.
        assert!(!rescue_blitz_table_layout(&mut doc));
    }

    #[::core::prelude::v1::test]
    fn floats_align_left_and_right_tables_side_by_side() {
        let html = r#"<!DOCTYPE html>
<html>
<body style="margin: 0;">
<table width="640" style="width: 640px;">
  <tr>
    <td align="center" style="padding: 0 40px;">
      <table width="100%">
        <tr>
          <td align="center">
            <table id="left-col" align="left" width="267" style="width: 267px;">
              <tr><td height="150">Image</td></tr>
            </table>
            <table id="right-col" align="right" width="267" style="width: 267px;">
              <tr><td height="150">Title</td></tr>
            </table>
          </td>
        </tr>
      </table>
    </td>
  </tr>
</table>
</body>
</html>"#;

        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport {
                    window_size: (900, 600),
                    hidpi_scale: 1.0,
                    color_scheme: ColorScheme::Light,
                    zoom: 1.0,
                }),
                ua_stylesheets: email_ua_stylesheets(),
                ..Default::default()
            },
        );
        doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));

        let left_id = doc.query_selector("#left-col").unwrap().unwrap();
        let right_id = doc.query_selector("#right-col").unwrap().unwrap();
        let left = doc.get_node(left_id).unwrap().final_layout();
        let right = doc.get_node(right_id).unwrap().final_layout();

        assert!(
            (left.location.y - right.location.y).abs() < 2.0,
            "expected left and right tables on the same row, got left.y={} right.y={}",
            left.location.y,
            right.location.y
        );
        assert!(
            right.location.x >= left.location.x + 250.0,
            "expected right table beside left table, got left.x={} right.x={}",
            left.location.x,
            right.location.x
        );
    }

    #[::core::prelude::v1::test]
    fn paints_at_the_viewports_scale_once() {
        // 50 CSS px at 2x (hidpi) x 1.5 (zoom) is 150 device px, not twice that.
        let html = r#"<!DOCTYPE html><html><body style="margin:0;background:#fff">
<div style="width:50px;height:20px;background:#f00"></div></body></html>"#;
        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport {
                    window_size: (400, 200),
                    hidpi_scale: 2.0,
                    color_scheme: ColorScheme::Light,
                    zoom: 1.5,
                }),
                ua_stylesheets: email_ua_stylesheets(),
                ..Default::default()
            },
        );
        doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));
        let mut scene = anyrender::recording::Scene::new();
        blitz_paint::paint_scene(&mut scene, &mut doc, 1.0, 400, 200, 0, 0);
        let mut renderer = VelloCpuImageRenderer::new(400, 200);
        let img = rasterize(&mut renderer, &scene, 400, 200).unwrap();
        let red = |x: u32, y: u32| img.get_pixel(x, y).0 == [0, 0, 255, 255]; // BGRA
        let width = (0..400).filter(|&x| red(x, 10)).count();
        let height = (0..200).filter(|&y| red(10, y)).count();
        assert_eq!((width, height), (150, 60));
    }

    #[::core::prelude::v1::test]
    fn tiles_cover_the_visible_rows() {
        let g = TileGeometry {
            phys_w: 800,
            total_phys_h: 5000,
            total_scale: 2.0,
        };
        assert_eq!(g.count(), 5);
        assert_eq!(g.tile(4), (4096, 904));
        // Scale 2: logical rows 0..400 are px 0..800, all in tile 0.
        assert_eq!(g.tiles_for((0.0, 400.0), 2.0, 0), 0..1);
        assert_eq!(g.tiles_for((0.0, 400.0), 2.0, 1), 0..2);
        // px 1000..2100 spans tiles 0..=2.
        assert_eq!(g.tiles_for((500.0, 1050.0), 2.0, 0), 0..3);
        // Clamped to the document, and nothing visible gives just the overscan.
        assert_eq!(g.tiles_for((2400.0, 9000.0), 2.0, 2), 2..5);
        assert_eq!(g.tiles_for((1200.0, 1200.0), 2.0, 1), 1..3);
    }

    #[::core::prelude::v1::test]
    fn recorded_tiles_match_direct_painting() {
        let html = r#"<!DOCTYPE html><html><body style="margin:0">
<div style="height:300px;background:linear-gradient(#f00,#00f)"></div>
<p style="font:20px sans-serif;color:#333">Hello <b>tiles</b> &mdash; scrolled text</p>
<table align="center" width="200" style="border:2px solid green"><tr><td>cell</td></tr></table>
<div style="height:600px;background:#eee;border-radius:12px;box-shadow:0 0 8px #000"></div>
</body></html>"#;
        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport {
                    window_size: (400, 800),
                    hidpi_scale: 1.5,
                    color_scheme: ColorScheme::Light,
                    zoom: 1.0,
                }),
                ua_stylesheets: email_ua_stylesheets(),
                ..Default::default()
            },
        );
        doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));
        // As the app paints: the scale is the viewport's, no extra zoom.
        let (w, h, scale) = (400u32, 256u32, 1.0f64);
        doc.set_viewport_scroll(DomPoint { x: 0.0, y: 200.0 });

        let mut renderer = VelloCpuImageRenderer::new(w, h);
        let mut direct = Vec::new();
        renderer.render_to_vec(
            |scene| blitz_paint::paint_scene(scene, &mut doc, scale, w, h, 0, 0),
            &mut direct,
        );

        let mut scene = anyrender::recording::Scene::new();
        blitz_paint::paint_scene(&mut scene, &mut doc, scale, w, h, 0, 0);
        let replayed = rasterize(&mut renderer, &scene, w, h).unwrap().into_raw();

        // `rasterize` composites over white and swaps to BGRA; do the same here.
        let mut differing = 0;
        for (d, r) in direct.chunks_exact(4).zip(replayed.chunks_exact(4)) {
            let inv = 255 - d[3];
            let want = [
                d[2].saturating_add(inv),
                d[1].saturating_add(inv),
                d[0].saturating_add(inv),
                255,
            ];
            if want != [r[0], r[1], r[2], r[3]] {
                differing += 1;
            }
        }
        assert!(direct.iter().any(|&b| b != 0), "nothing painted");
        assert_eq!(differing, 0, "replayed tile differs in {differing} px");
    }

    fn laid_out(html: &str, width: u32) -> HtmlDocument {
        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport {
                    window_size: (width, 600),
                    hidpi_scale: 1.0,
                    color_scheme: ColorScheme::Light,
                    zoom: 1.0,
                }),
                ua_stylesheets: email_ua_stylesheets(),
                ..Default::default()
            },
        );
        doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));
        for _ in 0..2 {
            if !rescue_blitz_table_layout(&mut doc) {
                break;
            }
            doc.set_incremental_layout(false);
            doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));
            doc.set_incremental_layout(true);
        }
        doc
    }

    fn layout_of(doc: &HtmlDocument, sel: &str) -> LaidOut {
        let id = doc.query_selector(sel).unwrap().unwrap();
        let l = doc.get_node(id).unwrap().final_layout();
        LaidOut {
            y: l.location.y,
            width: l.size.width,
            height: l.size.height,
        }
    }

    struct LaidOut {
        y: f32,
        width: f32,
        height: f32,
    }

    #[::core::prelude::v1::test]
    fn fixed_width_first_row_cells_stretch_to_fill_the_table() {
        // Outlook's template: a one-column 305px table whose first cell is a
        // 36px badge; the paragraphs below must wrap at 305px, not 36px.
        let html = r#"<!DOCTYPE html><html><body style="margin:0">
<table id="t" cellspacing="0" cellpadding="0" style="width:305px">
<tr><td id="badge" style="width:36px;height:36px"></td></tr>
<tr><td id="text">Many words that wrap at the width of the table, not the badge</td></tr>
</table>
<table id="two" cellspacing="0" cellpadding="0" width="400">
<tr><td id="a" width="50"></td><td id="b" width="150"></td></tr>
</table>
<table id="pct" cellspacing="0" cellpadding="0" style="width:50%">
<tr><td id="p" style="width:36px"></td></tr>
</table>
</body></html>"#;
        let doc = laid_out(html, 800);
        assert!((layout_of(&doc, "#text").width - 305.0).abs() < 1.0);
        assert!(layout_of(&doc, "#text").height < 40.0, "wraps at 305px");
        // Extra width goes to the columns in proportion to their widths.
        assert!((layout_of(&doc, "#a").width - 100.0).abs() < 1.0);
        assert!((layout_of(&doc, "#b").width - 300.0).abs() < 1.0);
        // A percentage table is left alone: px widths would go stale on resize.
        let p = doc.query_selector("#p").unwrap().unwrap();
        let style = doc.get_node(p).unwrap().attr(local_name!("style"));
        assert_eq!(style, Some("width:36px"));
    }

    #[::core::prelude::v1::test]
    fn table_height_is_a_minimum() {
        let html = r#"<!DOCTYPE html><html><body style="margin:0">
<table id="t" cellspacing="0" cellpadding="0" style="width:200px;height:50px">
<tr><td><div style="height:120px"></div></td></tr>
</table>
<div id="after">after</div>
</body></html>"#;
        let doc = laid_out(html, 800);
        assert!(layout_of(&doc, "#t").height >= 120.0);
        assert!(layout_of(&doc, "#after").y >= 120.0, "not painted over");
    }

    #[::core::prelude::v1::test]
    fn font_lists_without_a_generic_family_get_one() {
        let html = r#"<!DOCTYPE html><html><body>
<div id="v" style="font-family: Verdana"><span id="inherits">x</span></div>
<div id="t" style="font-family: 'Times New Roman'">x</div>
<div id="c" style="font-family: Consolas, NoSuchFont">x</div>
<div id="g" style="font-family: Verdana, serif">x</div>
</body></html>"#;
        let doc = laid_out(html, 800);
        let family = |sel: &str| {
            let id = doc.query_selector(sel).unwrap().unwrap();
            doc.resolved_style_value(id, "font-family")
        };
        assert_eq!(family("#v"), "Verdana, sans-serif");
        assert_eq!(family("#inherits"), "Verdana, sans-serif");
        assert_eq!(family("#t"), "Times New Roman, serif");
        assert_eq!(family("#c"), "Consolas, NoSuchFont, monospace");
        assert_eq!(family("#g"), "Verdana, serif");
    }

    #[::core::prelude::v1::test]
    fn images_shrink_to_their_cell_but_not_in_auto_width_boxes() {
        // Outlook's profile card: a 220px photo (here a 220px-wide image box)
        // in a 175px cell is shown 175px wide, as mail clients show it.
        let html = r#"<!DOCTYPE html><html><body style="margin:0">
<table cellspacing="0" cellpadding="0" style="width:175px"><tr><td style="width:175px">
<table align="center" cellspacing="0" cellpadding="0"><tr><td>
<img id="photo" style="width:220px;height:220px"></td></tr></table>
</td></tr></table>
<table cellspacing="0" cellpadding="0"><tr><td><img id="auto" width="300" height="100"></td></tr></table>
<div style="float:left"><img id="float" width="300" height="100"></div>
<div style="display:inline-block"><img id="inline" width="300" height="100"></div>
</body></html>"#;
        let doc = laid_out(html, 800);
        assert!((layout_of(&doc, "#photo").width - 175.0).abs() < 1.0);
        for sel in ["#auto", "#float", "#inline"] {
            let w = layout_of(&doc, sel).width;
            assert!((w - 300.0).abs() < 1.0, "{sel} = {w}");
        }
    }

    #[::core::prelude::v1::test]
    fn centers_align_center_tables() {
        // Newsletter wrappers: `<table width="640" align="center">`, no `margin: auto`.
        let html = r#"<!DOCTYPE html>
<html>
<body style="margin: 0;">
<table id="wrap" width="640" cellpadding="0" cellspacing="0" align="center">
  <tr><td>
    <table id="inner" width="600" align="CENTER"><tr><td height="40">Hi</td></tr></table>
  </td></tr>
</table>
</body>
</html>"#;

        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport {
                    window_size: (900, 600),
                    hidpi_scale: 1.0,
                    color_scheme: ColorScheme::Light,
                    zoom: 1.0,
                }),
                ua_stylesheets: email_ua_stylesheets(),
                ..Default::default()
            },
        );
        doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));

        let x = |sel: &str| {
            let id = doc.query_selector(sel).unwrap().unwrap();
            doc.get_node(id).unwrap().final_layout().location.x
        };
        assert!((x("#wrap") - 130.0).abs() < 2.0, "wrap x = {}", x("#wrap"));
        assert!(
            (x("#inner") - 20.0).abs() < 2.0,
            "inner x = {} (in its cell)",
            x("#inner")
        );
    }

    #[::core::prelude::v1::test]
    fn in_place_dom_find_highlights_and_restores_text_cleanly() {
        let html = "<!DOCTYPE html><html><body><p>Hello foo bar and Foo baz</p></body></html>";
        let mut doc = HtmlDocument::from_html(
            html,
            DocumentConfig {
                viewport: Some(Viewport {
                    window_size: (600, 400),
                    hidpi_scale: 1.0,
                    color_scheme: ColorScheme::Light,
                    zoom: 1.0,
                }),
                ua_stylesheets: email_ua_stylesheets(),
                ..Default::default()
            },
        );
        doc.resolve_frame(Timestamp::from_duration(Duration::ZERO));

        // 1. Apply in-place highlights for "foo" (2 smart-case matches).
        let mut marks = apply_dom_find_highlights(&mut doc, "foo", Some(0));
        assert_eq!(marks.len(), 2);
        assert_eq!(
            doc.query_selector("mark.gpui-find-cur").unwrap(),
            Some(marks[0])
        );

        // 2. O(1) active class flip to match 1.
        update_active_mark_class(&mut doc, &marks, Some(0), Some(1));
        assert_eq!(
            doc.query_selector("mark.gpui-find-cur").unwrap(),
            Some(marks[1])
        );

        // 3. Unwrap & coalesce text nodes, then search a longer spanning query "foo bar".
        clear_dom_find_highlights(&mut doc, &mut marks);
        assert!(marks.is_empty());
        assert_eq!(doc.query_selector("mark.gpui-find").unwrap(), None);

        let mut marks2 = apply_dom_find_highlights(&mut doc, "foo bar", Some(0));
        assert_eq!(marks2.len(), 1);
        clear_dom_find_highlights(&mut doc, &mut marks2);
        assert_eq!(doc.query_selector("mark.gpui-find").unwrap(), None);
    }
}
