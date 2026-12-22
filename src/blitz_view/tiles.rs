//! Tiled rasterizing: which tiles cover the view, painting them in the background, and keeping a few around.

use anyrender::ImageRenderer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::Point as DomPoint;
use image::{Frame, RgbaImage};
use smallvec::smallvec;
use std::sync::Arc;
use std::time::Instant;

use super::*;

/// Maximum physical pixel height per GPU tile when rendering tall auto-height emails.
pub(super) const MAX_TILE_HEIGHT_PX: u32 = 1024;

/// Tiles drawn past each edge of the visible part, ahead of scrolling.
pub(super) const OVERSCAN_TILES: u32 = 1;

/// Tiles kept (as textures) past each edge of the visible part; farther ones are freed.
const KEEP_TILES: u32 = 3;

#[derive(Clone)]
pub(super) struct RenderedTile {
    pub(super) image: Arc<RenderImage>,
    pub(super) width_px: u32,
    pub(super) height_px: u32,
    /// The `BlitzMailView::generation` it was drawn from; older ones are
    /// shown until their redraw lands.
    generation: u64,
}

/// Geometry of the laid-out auto-height document, in physical px.
#[derive(Copy, Clone, PartialEq)]
pub(super) struct TileGeometry {
    pub(super) phys_w: u32,
    pub(super) total_phys_h: u32,
    pub(super) total_scale: f32,
}

impl TileGeometry {
    pub(super) fn count(&self) -> u32 {
        self.total_phys_h.div_ceil(MAX_TILE_HEIGHT_PX)
    }

    /// Tiles overlapping logical rows `lo..hi` of the card (`scale`: px per
    /// logical px), widened by `extra` tiles each way.
    pub(super) fn tiles_for(
        &self,
        (lo, hi): (f32, f32),
        scale: f32,
        extra: u32,
    ) -> std::ops::Range<u32> {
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
    pub(super) fn tile(&self, ix: u32) -> (u32, u32) {
        let top = ix * MAX_TILE_HEIGHT_PX;
        (top, (self.total_phys_h - top).min(MAX_TILE_HEIGHT_PX))
    }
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

pub(super) fn rasterize(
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

impl BlitzMailView {
    /// `FillViewport`: draw the viewport on this thread.
    pub(super) fn render_viewport_tile(
        &mut self,
        phys_w: u32,
        phys_h: u32,
    ) -> Option<RenderedTile> {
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
    pub(super) fn schedule_tiles(&mut self, cx: &mut Context<Self>) {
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
}
