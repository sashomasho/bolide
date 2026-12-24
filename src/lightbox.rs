use std::{cell::Cell, path::PathBuf, rc::Rc, sync::Arc};

use gpui_kit::{Bounds, FocusHandle, Pixels, Point, RenderImage, Window};

use crate::mail::attachments::AttachmentMeta;

/// The most the lightbox zooms, in screen px per image px.
pub const LIGHTBOX_MAX_ZOOM: f32 = 16.0;
/// The space the lightbox keeps for its bar and the arrows on each side.
pub const LIGHTBOX_BAR_H: f32 = 56.0;
pub const LIGHTBOX_ARROW_W: f32 = 72.0;
pub const LIGHTBOX_BOTTOM: f32 = 32.0;

/// The image lightbox: a message's image attachments, one at a time.
pub struct LightboxState {
    pub message_path: PathBuf,
    pub items: Vec<AttachmentMeta>,
    pub cursor: usize,
    /// The shown image, decoded in the background (`None` while it loads).
    pub image: Option<Result<Arc<RenderImage>, String>>,
    /// Bumped per load, so a late one for an image stepped past is dropped.
    pub generation: u64,
    pub focus_handle: FocusHandle,
    /// Screen px per image px; `None` fits the image to the window.
    pub zoom: Option<f32>,
    /// How far the image is moved from the middle, in px.
    pub pan: (f32, f32),
    /// A drag in progress: where the mouse went down and the pan then.
    pub drag: Option<(Point<Pixels>, (f32, f32))>,
    /// Where the image area was painted, for zooming about the mouse.
    pub stage: Rc<Cell<Bounds<Pixels>>>,
}

/// The shown image's size and how far it fits, in px.
#[derive(Clone, Copy)]
pub struct LightboxGeometry {
    /// The image at 1:1, in px.
    pub w: f32,
    pub h: f32,
    /// The scale that fits it in the area (at most 1).
    pub fit: f32,
    /// The area the image is shown in.
    pub area_w: f32,
    pub area_h: f32,
}

impl LightboxGeometry {
    pub fn of(lb: &LightboxState, window: &Window) -> Option<Self> {
        let Some(Ok(image)) = &lb.image else {
            return None;
        };
        let size = image.size(0);
        let scale_factor = window.scale_factor();
        let (w, h) = (
            (size.width.0 as f32 / scale_factor).max(1.0),
            (size.height.0 as f32 / scale_factor).max(1.0),
        );
        let viewport = window.viewport_size();
        let (area_w, area_h) = (
            (f32::from(viewport.width) - 2.0 * LIGHTBOX_ARROW_W).max(64.0),
            (f32::from(viewport.height) - LIGHTBOX_BAR_H - LIGHTBOX_BOTTOM).max(64.0),
        );
        let fit = (area_w / w).min(area_h / h).min(1.0);
        Some(Self {
            w,
            h,
            fit,
            area_w,
            area_h,
        })
    }

    pub fn scale(&self, zoom: Option<f32>) -> f32 {
        zoom.unwrap_or(self.fit)
    }

    /// `pan` kept so the image never leaves a gap it could fill: an image
    /// smaller than the area stays in the middle.
    pub fn clamp_pan(&self, scale: f32, pan: (f32, f32)) -> (f32, f32) {
        clamp_pan(
            pan,
            (self.w * scale, self.h * scale),
            (self.area_w, self.area_h),
        )
    }
}

/// `pan` kept so an image of size `shown` covers as much of `area` as it can.
pub fn clamp_pan(pan: (f32, f32), shown: (f32, f32), area: (f32, f32)) -> (f32, f32) {
    let axis = |p: f32, s: f32, a: f32| {
        let slack = ((s - a) / 2.0).max(0.0);
        p.clamp(-slack, slack)
    };
    (axis(pan.0, shown.0, area.0), axis(pan.1, shown.1, area.1))
}

/// The pan that keeps the image point under `anchor` (from the area's
/// middle) in place when the scale goes from `old` to `new`.
pub fn pan_about(pan: (f32, f32), anchor: (f32, f32), old: f32, new: f32) -> (f32, f32) {
    let k = new / old;
    (
        anchor.0 - (anchor.0 - pan.0) * k,
        anchor.1 - (anchor.1 - pan.1) * k,
    )
}

#[cfg(test)]
mod lightbox_tests {
    use super::{clamp_pan, pan_about};

    #[::core::prelude::v1::test]
    fn a_smaller_image_stays_in_the_middle() {
        assert_eq!(
            clamp_pan((40.0, -30.0), (300.0, 200.0), (800.0, 600.0)),
            (0.0, 0.0)
        );
    }

    #[::core::prelude::v1::test]
    fn a_larger_image_moves_only_until_its_edge() {
        // 400 px wider than the area: 200 px each way; 100 px taller: 50.
        assert_eq!(
            clamp_pan((500.0, -10.0), (1200.0, 700.0), (800.0, 600.0)),
            (200.0, -10.0)
        );
        assert_eq!(
            clamp_pan((-500.0, -90.0), (1200.0, 700.0), (800.0, 600.0)),
            (-200.0, -50.0)
        );
    }

    #[::core::prelude::v1::test]
    fn zooming_keeps_the_point_under_the_mouse() {
        let (pan, anchor, old, new) = ((10.0, -20.0), (100.0, 50.0), 0.5, 2.0);
        let image_point =
            |pan: (f32, f32), s: f32| ((anchor.0 - pan.0) / s, (anchor.1 - pan.1) / s);
        let after = pan_about(pan, anchor, old, new);
        assert_eq!(image_point(pan, old), image_point(after, new));
        // About the middle, a centred image stays centred.
        assert_eq!(pan_about((0.0, 0.0), (0.0, 0.0), 1.0, 3.0), (0.0, 0.0));
    }
}
