//! Pure geometry: how a photo fits a viewport ("contain" / "cover"), how big
//! the decoded texture should be, and the pan/zoom rectangles of the
//! Ken Burns-like styles. No GTK here, so everything is unit-tested.

/// How a photo fills its box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Fit {
    /// The whole photo is visible; letterboxed over the background.
    #[default]
    Contain,
    /// The photo fills the whole box; the excess is cropped.
    Cover,
}

/// Axis-aligned rectangle in logical (widget) pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// A `width` × `height` rectangle at the origin.
    pub const fn from_size(width: f32, height: f32) -> Self {
        Self::new(0.0, 0.0, width, height)
    }

    pub fn center(&self) -> (f32, f32) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }

    pub fn right(&self) -> f32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }

    /// Whether `self` fully contains `other` (with a small tolerance).
    pub fn contains_rect(&self, other: &Rect) -> bool {
        const EPS: f32 = 1e-3;
        self.x <= other.x + EPS
            && self.y <= other.y + EPS
            && self.right() >= other.right() - EPS
            && self.bottom() >= other.bottom() - EPS
    }

    pub fn to_graphene(self) -> gtk::graphene::Rect {
        gtk::graphene::Rect::new(self.x, self.y, self.width, self.height)
    }
}

/// Scale factor that makes a `content_w` × `content_h` box fit `box_w` ×
/// `box_h` with `fit`. Degenerate sizes give 0.
pub fn fit_scale(content_w: f32, content_h: f32, box_w: f32, box_h: f32, fit: Fit) -> f32 {
    if content_w <= 0.0 || content_h <= 0.0 || box_w <= 0.0 || box_h <= 0.0 {
        return 0.0;
    }
    let sx = box_w / content_w;
    let sy = box_h / content_h;
    match fit {
        Fit::Contain => sx.min(sy),
        Fit::Cover => sx.max(sy),
    }
}

/// Where a `content_w` × `content_h` photo goes inside `bounds`, centred.
/// With [`Fit::Cover`] the result is larger than `bounds` on one axis.
pub fn fit_rect(content_w: f32, content_h: f32, bounds: Rect, fit: Fit) -> Rect {
    let s = fit_scale(content_w, content_h, bounds.width, bounds.height, fit);
    let (w, h) = (content_w * s, content_h * s);
    let (cx, cy) = bounds.center();
    Rect::new(cx - w / 2.0, cy - h / 2.0, w, h)
}

/// How much bigger than the target a [`Fit::Cover`] texture may be on its
/// long axis. Keeps a bit of the excess (so styles can pan) without keeping
/// a whole panorama in memory.
pub const MAX_COVER_OVERSCAN: f64 = 1.5;

/// What the loader does with a decoded image: crop `crop` (in source
/// pixels), then resize it to `out_width` × `out_height`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScalePlan {
    pub crop_x: f64,
    pub crop_y: f64,
    pub crop_width: f64,
    pub crop_height: f64,
    pub out_width: u32,
    pub out_height: u32,
}

impl ScalePlan {
    /// Whether the plan keeps the source as it is (no crop, no resize).
    pub fn is_identity(&self, src_w: u32, src_h: u32) -> bool {
        self.out_width == src_w
            && self.out_height == src_h
            && self.crop_x == 0.0
            && self.crop_y == 0.0
            && self.crop_width == f64::from(src_w)
            && self.crop_height == f64::from(src_h)
    }
}

/// Plans the texture for a `src_w` × `src_h` image shown in a `dst_w` ×
/// `dst_h` (device pixels) box with `fit`. Never upscales: the GPU does that
/// for free. With [`Fit::Cover`] the image is cropped (centred) so that the
/// result is at most [`MAX_COVER_OVERSCAN`] times the box on each axis.
pub fn scale_plan(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32, fit: Fit) -> ScalePlan {
    let (sw, sh) = (f64::from(src_w.max(1)), f64::from(src_h.max(1)));
    let (dw, dh) = (f64::from(dst_w.max(1)), f64::from(dst_h.max(1)));
    let scale = match fit {
        Fit::Contain => (dw / sw).min(dh / sh),
        Fit::Cover => (dw / sw).max(dh / sh),
    }
    .min(1.0);

    let (mut cw, mut ch) = (sw, sh);
    if fit == Fit::Cover {
        // Largest source region that still fits in the overscan box once scaled.
        cw = cw.min(dw * MAX_COVER_OVERSCAN / scale).max(1.0);
        ch = ch.min(dh * MAX_COVER_OVERSCAN / scale).max(1.0);
    }
    let out_width = ((cw * scale).round() as u32).max(1);
    let out_height = ((ch * scale).round() as u32).max(1);
    // Integer crops avoid blurring the edges when nothing is scaled.
    let (cw, ch) = if scale >= 1.0 {
        (f64::from(out_width), f64::from(out_height))
    } else {
        (cw, ch)
    };
    ScalePlan {
        crop_x: ((sw - cw) / 2.0).floor().max(0.0),
        crop_y: ((sh - ch) / 2.0).floor().max(0.0),
        crop_width: cw,
        crop_height: ch,
        out_width,
        out_height,
    }
}

/// Pan/zoom rectangle of a photo that must always cover `viewport`.
///
/// `zoom` ≥ 1 multiplies the cover size; `pan_x`/`pan_y` in `-1..=1` move
/// the photo inside the slack that zoom and aspect ratio leave (−1 = show
/// the left/top edge, 1 = the right/bottom edge).
pub fn pan_zoom_rect(
    content_w: f32,
    content_h: f32,
    viewport: Rect,
    zoom: f32,
    pan_x: f32,
    pan_y: f32,
) -> Rect {
    let base = fit_rect(content_w, content_h, viewport, Fit::Cover);
    let zoom = zoom.max(1.0);
    let (w, h) = (base.width * zoom, base.height * zoom);
    let slack_x = (w - viewport.width).max(0.0) / 2.0;
    let slack_y = (h - viewport.height).max(0.0) / 2.0;
    let (cx, cy) = viewport.center();
    // Panning towards the right edge moves the photo to the left.
    let x = cx - w / 2.0 - pan_x.clamp(-1.0, 1.0) * slack_x;
    let y = cy - h / 2.0 - pan_y.clamp(-1.0, 1.0) * slack_y;
    Rect::new(x, y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    #[test]
    fn contain_letterboxes_wide_photo() {
        let r = fit_rect(
            4000.0,
            1000.0,
            Rect::from_size(1920.0, 1080.0),
            Fit::Contain,
        );
        assert!(approx(r.width, 1920.0));
        assert!(approx(r.height, 480.0));
        assert!(approx(r.x, 0.0));
        assert!(approx(r.y, 300.0));
    }

    #[test]
    fn contain_pillarboxes_portrait_photo() {
        let r = fit_rect(
            1000.0,
            2000.0,
            Rect::from_size(1920.0, 1080.0),
            Fit::Contain,
        );
        assert!(approx(r.height, 1080.0));
        assert!(approx(r.width, 540.0));
        assert!(approx(r.x, 690.0));
        assert!(approx(r.y, 0.0));
    }

    #[test]
    fn contain_upscales_small_photo() {
        let r = fit_rect(192.0, 108.0, Rect::from_size(1920.0, 1080.0), Fit::Contain);
        assert_eq!(r, Rect::from_size(1920.0, 1080.0));
    }

    #[test]
    fn cover_fills_and_centres() {
        let vp = Rect::new(10.0, 20.0, 1920.0, 1080.0);
        let r = fit_rect(1000.0, 1000.0, vp, Fit::Cover);
        assert!(approx(r.width, 1920.0));
        assert!(approx(r.height, 1920.0));
        assert!(r.contains_rect(&vp));
        let (cx, cy) = r.center();
        assert!(approx(cx, 970.0) && approx(cy, 560.0));
    }

    #[test]
    fn degenerate_sizes_do_not_panic() {
        assert_eq!(fit_scale(0.0, 10.0, 100.0, 100.0, Fit::Cover), 0.0);
        let r = fit_rect(10.0, 10.0, Rect::from_size(0.0, 0.0), Fit::Contain);
        assert_eq!(r.width, 0.0);
    }

    #[test]
    fn plan_contain_downscales_to_box() {
        let p = scale_plan(6000, 4000, 3840, 2160, Fit::Contain);
        assert_eq!((p.out_width, p.out_height), (3240, 2160));
        assert_eq!((p.crop_width, p.crop_height), (6000.0, 4000.0));
    }

    #[test]
    fn plan_never_upscales() {
        let p = scale_plan(800, 600, 3840, 2160, Fit::Contain);
        assert!(p.is_identity(800, 600));
        let p = scale_plan(800, 600, 3840, 2160, Fit::Cover);
        assert!(p.is_identity(800, 600));
    }

    #[test]
    fn plan_cover_covers_box() {
        let p = scale_plan(6000, 4000, 1920, 1080, Fit::Cover);
        assert!(p.out_width >= 1920 && p.out_height >= 1080);
        assert_eq!(p.out_height, 1280);
    }

    #[test]
    fn plan_cover_crops_panoramas() {
        // 8:1 panorama on a 16:9 screen: keep at most 1.5× the width.
        let p = scale_plan(16000, 2000, 1920, 1080, Fit::Cover);
        assert_eq!(p.out_height, 1080);
        assert_eq!(p.out_width, 2880);
        let centred = (16000.0 - p.crop_width) / 2.0;
        assert!((p.crop_x - centred).abs() <= 1.0);
        assert!(p.crop_x + p.crop_width <= 16000.0);
    }

    #[test]
    fn pan_zoom_always_covers_viewport() {
        let vp = Rect::from_size(1920.0, 1080.0);
        for &(w, h) in &[(4000.0, 3000.0), (1000.0, 3000.0), (5000.0, 1000.0)] {
            for &zoom in &[1.0, 1.07, 1.15] {
                for &pan in &[-1.0, -0.3, 0.0, 0.5, 1.0] {
                    let r = pan_zoom_rect(w, h, vp, zoom, pan, -pan);
                    assert!(r.contains_rect(&vp), "{w}x{h} z={zoom} p={pan}: {r:?}");
                }
            }
        }
    }

    #[test]
    fn pan_extremes_touch_edges() {
        let vp = Rect::from_size(1000.0, 1000.0);
        let r = pan_zoom_rect(2000.0, 1000.0, vp, 1.0, 1.0, 0.0);
        assert!(approx(r.right(), 1000.0));
        let r = pan_zoom_rect(2000.0, 1000.0, vp, 1.0, -1.0, 0.0);
        assert!(approx(r.x, 0.0));
    }
}
