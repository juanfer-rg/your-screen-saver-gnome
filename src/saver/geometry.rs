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

/// Most photos a [`panel_layout`] puts on screen at once.
pub const MAX_PANEL_PHOTOS: usize = 4;

/// Extra cost per additional photo in a panel, so one photo wins unless
/// more photos clearly crop less.
const PANEL_PHOTO_PENALTY: f32 = 0.04;

/// Whether a panel's photos sit side by side or stacked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelDirection {
    /// Side by side, each one full height (portraits on a wide screen).
    Columns,
    /// Stacked, each one full width (panoramas).
    Rows,
}

/// Photos that fill a viewport together, without bars.
#[derive(Debug, Clone, PartialEq)]
pub struct Panel {
    pub direction: PanelDirection,
    /// Indices (into the `aspects` given to [`panel_layout`]) of the photos
    /// used, in order; always starts with 0.
    pub photos: Vec<usize>,
    /// One box per photo used, tiling the viewport exactly. Each photo is
    /// cover-fitted into its box.
    pub rects: Vec<Rect>,
    /// Fraction of each photo cropped away (the same for all of them).
    pub crop: f32,
}

/// Width of the thin separator between the photos of a panel, for a
/// viewport `height` logical pixels tall (~3 px on a 1080p screen).
pub fn panel_gap(height: f32) -> f32 {
    (height * 0.0028).max(2.0)
}

/// Shrinks a panel `tile` by half of `gap` on every side it shares with
/// another tile (sides on the edge of `viewport` stay put), so neighbouring
/// photos are separated by a `gap`-wide line of background.
pub fn inset_tile(tile: Rect, viewport: Rect, gap: f32) -> Rect {
    const EPS: f32 = 0.5;
    let half = gap / 2.0;
    let left = if tile.x > viewport.x + EPS { half } else { 0.0 };
    let top = if tile.y > viewport.y + EPS { half } else { 0.0 };
    let right = if tile.right() < viewport.right() - EPS {
        half
    } else {
        0.0
    };
    let bottom = if tile.bottom() < viewport.bottom() - EPS {
        half
    } else {
        0.0
    };
    Rect::new(
        tile.x + left,
        tile.y + top,
        (tile.width - left - right).max(0.0),
        (tile.height - top - bottom).max(0.0),
    )
}

/// At most this many candidates are considered by [`panel_layout`].
const MAX_PANEL_CANDIDATES: usize = 8;

/// Fills `viewport` with photo 0 of `aspects` (width / height) plus up to
/// `max − 1` partners picked from the following ones, side by side or
/// stacked, choosing whatever crops the photos least (with a small
/// preference for fewer photos). Photo 0 always comes first, so the show
/// keeps its order; partners keep their relative order.
///
/// Boxes are proportional to the photos' aspect ratios, so every photo is
/// cropped by the same small fraction and no black bars are left. `None` if
/// there are no photos, photo 0 has no valid size, or the viewport is empty.
pub fn panel_layout(aspects: &[f32], viewport: Rect, max: usize) -> Option<Panel> {
    if viewport.width <= 0.0 || viewport.height <= 0.0 {
        return None;
    }
    let valid = |a: f32| a.is_finite() && a > 0.0;
    if !aspects.first().is_some_and(|a| valid(*a)) {
        return None;
    }
    let screen = viewport.width / viewport.height;
    let candidates = aspects.len().min(MAX_PANEL_CANDIDATES);
    let mut best: Option<(f32, Vec<usize>, PanelDirection, f32)> = None;
    // Every subset that contains photo 0 (bit 0 always set).
    for mask in (1u32..(1 << candidates)).step_by(2) {
        let photos: Vec<usize> = (0..candidates).filter(|i| mask & (1 << i) != 0).collect();
        if photos.len() > max.max(1) || photos.iter().any(|&i| !valid(aspects[i])) {
            continue;
        }
        let wide: f32 = photos.iter().map(|&i| aspects[i]).sum();
        let tall: f32 = photos.iter().map(|&i| 1.0 / aspects[i]).sum();
        for direction in [PanelDirection::Columns, PanelDirection::Rows] {
            if photos.len() == 1 && direction == PanelDirection::Rows {
                continue; // Same as one column.
            }
            // How much wider than the screen the photos are, side by side
            // at full height (or stacked at full width).
            let ratio = match direction {
                PanelDirection::Columns => wide / screen,
                PanelDirection::Rows => screen * tall,
            };
            let crop = 1.0 - ratio.min(1.0 / ratio);
            let score = crop + PANEL_PHOTO_PENALTY * (photos.len() - 1) as f32;
            if best.as_ref().is_none_or(|(s, ..)| score < *s - 1e-6) {
                best = Some((score, photos.clone(), direction, crop));
            }
        }
    }
    let (_, photos, direction, crop) = best?;
    let count = photos.len();
    let mut rects = Vec::with_capacity(count);
    match direction {
        PanelDirection::Columns => {
            let total: f32 = photos.iter().map(|&i| aspects[i]).sum();
            let mut x = viewport.x;
            for (n, &i) in photos.iter().enumerate() {
                let right = if n + 1 == count {
                    viewport.right()
                } else {
                    x + viewport.width * aspects[i] / total
                };
                rects.push(Rect::new(x, viewport.y, right - x, viewport.height));
                x = right;
            }
        }
        PanelDirection::Rows => {
            let total: f32 = photos.iter().map(|&i| 1.0 / aspects[i]).sum();
            let mut y = viewport.y;
            for (n, &i) in photos.iter().enumerate() {
                let bottom = if n + 1 == count {
                    viewport.bottom()
                } else {
                    y + viewport.height * (1.0 / aspects[i]) / total
                };
                rects.push(Rect::new(viewport.x, y, viewport.width, bottom - y));
                y = bottom;
            }
        }
    }
    Some(Panel {
        direction,
        photos,
        rects,
        crop,
    })
}

/// Collage templates that put several photos on screen even when each one
/// alone would fit it (see [`mosaic_candidates`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MosaicKind {
    /// 2 × 2 grid: tiles with the screen's shape (ideal for landscapes).
    Grid,
    /// One large tile (2/3 of the width) and two stacked on the right.
    BigLeft,
    /// The same, mirrored.
    BigRight,
    /// One wide tile (2/3 of the height) over two side by side (panoramas).
    BigTop,
    /// One large tile (2/3 of the width) and three small ones stacked on the
    /// right, each with the screen's shape.
    BigLeft3,
    /// The same, mirrored.
    BigRight3,
}

impl MosaicKind {
    pub const ALL: [Self; 6] = [
        Self::Grid,
        Self::BigLeft,
        Self::BigRight,
        Self::BigTop,
        Self::BigLeft3,
        Self::BigRight3,
    ];

    /// Tiles of the template in `viewport`; the first one is the large one.
    pub fn rects(self, v: Rect) -> Vec<Rect> {
        let (w, h) = (v.width, v.height);
        match self {
            Self::Grid => {
                let (hw, hh) = (w / 2.0, h / 2.0);
                vec![
                    Rect::new(v.x, v.y, hw, hh),
                    Rect::new(v.x + hw, v.y, w - hw, hh),
                    Rect::new(v.x, v.y + hh, hw, h - hh),
                    Rect::new(v.x + hw, v.y + hh, w - hw, h - hh),
                ]
            }
            Self::BigLeft | Self::BigRight => {
                let big = w * 2.0 / 3.0;
                let hh = h / 2.0;
                let (bx, sx) = if self == Self::BigLeft {
                    (v.x, v.x + big)
                } else {
                    (v.x + w - big, v.x)
                };
                vec![
                    Rect::new(bx, v.y, big, h),
                    Rect::new(sx, v.y, w - big, hh),
                    Rect::new(sx, v.y + hh, w - big, h - hh),
                ]
            }
            Self::BigLeft3 | Self::BigRight3 => {
                let big = w * 2.0 / 3.0;
                let (bx, sx) = if self == Self::BigLeft3 {
                    (v.x, v.x + big)
                } else {
                    (v.x + w - big, v.x)
                };
                let third = h / 3.0;
                vec![
                    Rect::new(bx, v.y, big, h),
                    Rect::new(sx, v.y, w - big, third),
                    Rect::new(sx, v.y + third, w - big, third),
                    Rect::new(sx, v.y + 2.0 * third, w - big, h - 2.0 * third),
                ]
            }
            Self::BigTop => {
                let big = h * 2.0 / 3.0;
                let hw = w / 2.0;
                vec![
                    Rect::new(v.x, v.y, w, big),
                    Rect::new(v.x, v.y + big, hw, h - big),
                    Rect::new(v.x + hw, v.y + big, w - hw, h - big),
                ]
            }
        }
    }
}

/// Photos laid out as a collage by [`mosaic_candidates`].
#[derive(Debug, Clone, PartialEq)]
pub struct Mosaic {
    pub kind: MosaicKind,
    /// Indices into the `aspects` given to [`mosaic_candidates`], one per
    /// tile; always starts with 0 (which gets the large tile).
    pub photos: Vec<usize>,
    /// One tile per photo, tiling the viewport exactly.
    pub rects: Vec<Rect>,
    /// Average fraction of each photo cropped away.
    pub crop: f32,
}

/// Fraction of a photo with aspect `photo` cropped away when it covers a
/// box with aspect `tile` (both width / height).
pub fn cover_crop(photo: f32, tile: f32) -> f32 {
    if !(photo.is_finite() && tile.is_finite() && photo > 0.0 && tile > 0.0) {
        return 1.0;
    }
    1.0 - (photo / tile).min(tile / photo)
}

/// Every collage template that fits photo 0 of `aspects` (width / height)
/// in its large tile plus, in each other tile, the best-matching photo
/// among the next ones, cropping `max_crop` or less on average. Sorted
/// from least to most cropped.
pub fn mosaic_candidates(aspects: &[f32], viewport: Rect, max_crop: f32) -> Vec<Mosaic> {
    if viewport.width <= 0.0 || viewport.height <= 0.0 {
        return Vec::new();
    }
    let valid = |a: f32| a.is_finite() && a > 0.0;
    if !aspects.first().is_some_and(|a| valid(*a)) {
        return Vec::new();
    }
    let candidates = aspects.len().min(MAX_PANEL_CANDIDATES);
    let mut found = Vec::new();
    for kind in MosaicKind::ALL {
        let rects = kind.rects(viewport);
        let shape = |r: &Rect| r.width / r.height;
        let mut free: Vec<usize> = (1..candidates).filter(|&i| valid(aspects[i])).collect();
        if free.len() + 1 < rects.len() {
            continue;
        }
        let mut photos = vec![0];
        let mut total = cover_crop(aspects[0], shape(&rects[0]));
        for rect in &rects[1..] {
            let tile = shape(rect);
            let (k, _) = free
                .iter()
                .enumerate()
                .min_by(|a, b| {
                    cover_crop(aspects[*a.1], tile).total_cmp(&cover_crop(aspects[*b.1], tile))
                })
                .expect("enough photos");
            let index = free.remove(k);
            total += cover_crop(aspects[index], tile);
            photos.push(index);
        }
        let crop = total / photos.len() as f32;
        if crop <= max_crop {
            found.push(Mosaic {
                kind,
                photos,
                rects,
                crop,
            });
        }
    }
    found.sort_by(|a, b| a.crop.total_cmp(&b.crop));
    found
}

/// The least-cropped collage from [`mosaic_candidates`].
pub fn mosaic_layout(aspects: &[f32], viewport: Rect, max_crop: f32) -> Option<Mosaic> {
    mosaic_candidates(aspects, viewport, max_crop)
        .into_iter()
        .next()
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

    fn assert_tiles(panel: &Panel, vp: Rect) {
        let area: f32 = panel.rects.iter().map(|r| r.width * r.height).sum();
        assert!((area - vp.width * vp.height).abs() < 1.0, "{panel:?}");
        for r in &panel.rects {
            assert!(vp.contains_rect(r), "{r:?}");
        }
    }

    #[test]
    fn panel_single_photo_for_matching_aspect() {
        let vp = Rect::from_size(1920.0, 1080.0);
        let p = panel_layout(&[16.0 / 9.0, 0.6, 0.6], vp, MAX_PANEL_PHOTOS).unwrap();
        assert_eq!(p.rects, vec![vp]);
        assert!(p.crop < 1e-3);
        // A 3:2 photo alone beats chopping it into columns.
        let p = panel_layout(&[1.5, 1.5, 1.5], vp, MAX_PANEL_PHOTOS).unwrap();
        assert_eq!(p.rects.len(), 1);
    }

    #[test]
    fn panel_portraits_side_by_side() {
        let vp = Rect::from_size(1920.0, 1080.0);
        let portrait = 2.0 / 3.0;
        let p = panel_layout(&[portrait; 4], vp, MAX_PANEL_PHOTOS).unwrap();
        assert_eq!(p.direction, PanelDirection::Columns);
        assert_eq!(p.rects.len(), 3);
        assert!(p.crop < 0.15, "{p:?}");
        assert_tiles(&p, vp);
        // Only what is available is used.
        let p = panel_layout(&[portrait], vp, MAX_PANEL_PHOTOS).unwrap();
        assert_eq!(p.rects, vec![vp]);
    }

    #[test]
    fn panel_panoramas_stacked() {
        let vp = Rect::new(10.0, 20.0, 1920.0, 1080.0);
        let p = panel_layout(&[3.5, 3.5, 3.5], vp, MAX_PANEL_PHOTOS).unwrap();
        assert_eq!(p.direction, PanelDirection::Rows);
        assert_eq!(p.rects.len(), 2);
        assert_tiles(&p, vp);
    }

    #[test]
    fn panel_mixed_widths_are_proportional() {
        let vp = Rect::from_size(1000.0, 500.0);
        let p = panel_layout(&[0.5, 1.0, 0.5], vp, 3).unwrap();
        assert_eq!(p.rects.len(), 3);
        assert!(approx(p.rects[0].width, 250.0));
        assert!(approx(p.rects[1].width, 500.0));
        assert!(approx(p.rects[2].right(), 1000.0));
        assert!(p.crop < 1e-3);
    }

    #[test]
    fn panel_degenerate_input() {
        let vp = Rect::from_size(1920.0, 1080.0);
        assert!(panel_layout(&[], vp, 4).is_none());
        assert!(panel_layout(&[1.0], Rect::from_size(0.0, 10.0), 4).is_none());
        assert!(panel_layout(&[0.0], vp, 4).is_none());
        // Broken partners are skipped; a broken first photo gives nothing.
        let p = panel_layout(&[0.6, f32::NAN, 0.6], vp, 4).unwrap();
        assert_eq!(p.photos, vec![0, 2]);
        assert!(panel_layout(&[f32::NAN, 0.6], vp, 4).is_none());
    }

    #[test]
    fn tiles_are_separated_inside_only() {
        let vp = Rect::from_size(1000.0, 500.0);
        let left = inset_tile(Rect::new(0.0, 0.0, 400.0, 500.0), vp, 4.0);
        let middle = inset_tile(Rect::new(400.0, 0.0, 300.0, 500.0), vp, 4.0);
        let right = inset_tile(Rect::new(700.0, 0.0, 300.0, 500.0), vp, 4.0);
        assert_eq!(left, Rect::new(0.0, 0.0, 398.0, 500.0));
        assert_eq!(middle, Rect::new(402.0, 0.0, 296.0, 500.0));
        assert_eq!(right, Rect::new(702.0, 0.0, 298.0, 500.0));
        // A single full-screen tile is untouched.
        assert_eq!(inset_tile(vp, vp, 4.0), vp);
        assert_eq!(panel_gap(1080.0).round(), 3.0);
        assert_eq!(panel_gap(100.0), 2.0);
    }

    #[test]
    fn panel_picks_matching_partners() {
        let vp = Rect::from_size(1920.0, 1080.0);
        let wide = 16.0 / 9.0;
        // A portrait waits for other portraits instead of cropping the
        // landscapes queued right after it.
        let p = panel_layout(&[0.5, wide, wide, 0.55, 0.6], vp, MAX_PANEL_PHOTOS).unwrap();
        assert_eq!(p.photos[0], 0);
        assert!(p.photos.iter().all(|&i| i != 1 && i != 2), "{p:?}");
        assert!(p.crop < 0.1, "{p:?}");
        assert_tiles(&p, vp);
        // A landscape that already fills the screen goes alone.
        let p = panel_layout(&[wide, 0.5, 0.5], vp, MAX_PANEL_PHOTOS).unwrap();
        assert_eq!(p.photos, vec![0]);
    }

    #[test]
    fn mosaic_templates_tile_the_viewport() {
        let vp = Rect::new(10.0, 20.0, 1920.0, 1080.0);
        for kind in MosaicKind::ALL {
            let rects = kind.rects(vp);
            let area: f32 = rects.iter().map(|r| r.width * r.height).sum();
            assert!(approx(area, vp.width * vp.height), "{kind:?}");
            for r in &rects {
                assert!(vp.contains_rect(r), "{kind:?}: {r:?}");
            }
            // The first tile is the largest.
            let first = rects[0].width * rects[0].height;
            assert!(rects.iter().all(|r| r.width * r.height <= first + 1e-3));
        }
    }

    #[test]
    fn landscapes_make_a_grid() {
        let vp = Rect::from_size(1920.0, 1080.0);
        let wide = 16.0 / 9.0;
        let m = mosaic_layout(&[wide, wide, wide, wide], vp, 0.4).unwrap();
        assert_eq!(m.kind, MosaicKind::Grid);
        assert_eq!(m.photos, vec![0, 1, 2, 3]);
        assert!(m.crop < 1e-3);
        // 4:3-ish photos fit the large + small tiles (≈1.19) better than a
        // grid.
        let m = mosaic_layout(&[1.3, 1.25, 1.2, f32::NAN], vp, 0.4).unwrap();
        assert!(matches!(m.kind, MosaicKind::BigLeft | MosaicKind::BigRight));
        // Each small tile gets the photo that fits it best.
        assert_eq!(m.photos, vec![0, 2, 1]);
        // Landscapes can also go as one large + three small (the small ones
        // have the screen's shape, only the large one is cropped).
        let all = mosaic_candidates(&[wide, wide, wide, wide], vp, 0.4);
        let kinds: Vec<MosaicKind> = all.iter().map(|m| m.kind).collect();
        assert!(kinds.contains(&MosaicKind::BigLeft3) && kinds.contains(&MosaicKind::BigRight3));
        assert!(all.windows(2).all(|w| w[0].crop <= w[1].crop));
        // Panoramas go on top.
        let m = mosaic_layout(&[2.7, 2.6, 2.5], vp, 0.4).unwrap();
        assert_eq!(m.kind, MosaicKind::BigTop);
    }

    #[test]
    fn mosaic_needs_enough_matching_photos() {
        let vp = Rect::from_size(1920.0, 1080.0);
        assert!(mosaic_layout(&[1.5, 1.5], vp, 0.4).is_none());
        assert!(mosaic_layout(&[f32::NAN, 1.5, 1.5, 1.5], vp, 0.4).is_none());
        // Portraits would be cropped too much in any collage.
        assert!(mosaic_layout(&[0.5, 0.5, 0.5, 0.5], vp, 0.4).is_none());
        // Photo 0 always comes first; the portrait is left out.
        let m = mosaic_layout(&[1.7, 0.5, 1.8, 1.7, 1.78], vp, 0.4).unwrap();
        assert_eq!(m.photos[0], 0);
        let mut rest = m.photos[1..].to_vec();
        rest.sort_unstable();
        assert_eq!(rest, vec![2, 3, 4]);
    }
}
