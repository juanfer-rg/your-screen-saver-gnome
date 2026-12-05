//! The retained-per-frame scene a [`Style`](crate::styles::Style) fills and
//! [`SaverCanvas`](super::canvas::SaverCanvas) draws.
//!
//! Model: a background colour plus an ordered list of [`Layer`]s (painted
//! bottom to top). A layer has a group opacity, an optional full-viewport
//! fill painted under its items, and a list of [`SceneItem`]s. Group opacity
//! is what makes a correct cross-fade: the incoming photo goes in a layer
//! with `fill = background` and `opacity = t`, so the result is exactly
//! `(1 − t)·old + t·new` even where the two photos do not overlap.
//!
//! Styles usually call [`Scene::clear`] at the start of
//! [`Style::advance`](crate::styles::Style::advance) and rebuild the layers
//! every frame; the vectors keep their capacity, so this does not allocate.
//!
//! Extending (Stage 3): new optional effects are added as fields with a
//! neutral default plus a builder method on [`SceneItem`] (e.g. a reflection
//! mask), so existing styles keep compiling.

use gtk::gdk;
use gtk::gsk;

use super::geometry::Rect;

pub use gsk::ScalingFilter;

/// Logical size of the area a style draws in, plus the device scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Viewport {
    /// Logical (widget) pixels.
    pub width: f32,
    pub height: f32,
    /// Device pixels per logical pixel (may be fractional, e.g. 1.25).
    pub scale: f64,
}

impl Viewport {
    pub const fn new(width: f32, height: f32, scale: f64) -> Self {
        Self {
            width,
            height,
            scale,
        }
    }

    /// The viewport as a rectangle at the origin.
    pub fn rect(&self) -> Rect {
        Rect::from_size(self.width, self.height)
    }

    /// Size in device pixels (what the loader should decode to).
    pub fn device_size(&self) -> (u32, u32) {
        let w = (f64::from(self.width) * self.scale).ceil().max(1.0) as u32;
        let h = (f64::from(self.height) * self.scale).ceil().max(1.0) as u32;
        (w, h)
    }

    pub fn is_empty(&self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }
}

impl Default for Viewport {
    fn default() -> Self {
        Self::new(1920.0, 1080.0, 1.0)
    }
}

/// What an item paints.
#[derive(Debug, Clone, PartialEq)]
pub enum Content {
    /// A photo (or any texture), stretched to the item's rect.
    Texture(gdk::Texture),
    /// A solid colour (frames, borders, placeholders…).
    Color(gdk::RGBA),
}

/// A drop shadow painted under an item (outset box shadow of its rect).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shadow {
    pub color: gdk::RGBA,
    pub dx: f32,
    pub dy: f32,
    pub blur: f32,
    pub spread: f32,
}

impl Shadow {
    /// A soft black shadow, offset down.
    pub fn soft(blur: f32, dy: f32, alpha: f32) -> Self {
        Self {
            color: gdk::RGBA::new(0.0, 0.0, 0.0, alpha),
            dx: 0.0,
            dy,
            blur,
            spread: 0.0,
        }
    }
}

/// An alpha mask along a line: alpha goes linearly from `from` at `start`
/// to `to` at `end` (and stays at those values beyond them), in the same
/// coordinates as the item's `rect` (before its transform). Used for the
/// fading reflections.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FadeMask {
    pub start: (f32, f32),
    pub end: (f32, f32),
    pub from: f32,
    pub to: f32,
}

impl FadeMask {
    /// Vertical fade from `from` at `y0` to `to` at `y1`.
    pub fn vertical(y0: f32, y1: f32, from: f32, to: f32) -> Self {
        Self {
            start: (0.0, y0),
            end: (0.0, y1),
            from: from.clamp(0.0, 1.0),
            to: to.clamp(0.0, 1.0),
        }
    }
}

/// One thing to draw.
///
/// Drawing order: `transform` is applied (in viewport coordinates, origin
/// top-left), then the shadow of `rect` (not clipped), then the content
/// stretched to `rect` inside `clip` (rounded by `corner_radius`) and
/// through `mask`, all at `opacity` (outside the item's clip, or its rect
/// if it has no clip, a masked item is not drawn).
#[derive(Debug, Clone, PartialEq)]
pub struct SceneItem {
    pub content: Content,
    /// Destination rectangle, logical pixels, before `transform`.
    pub rect: Rect,
    pub transform: Option<gsk::Transform>,
    /// Only this part is drawn (same coordinates as `rect`), e.g. a
    /// cover-fitted photo inside its tile.
    pub clip: Option<Rect>,
    /// `0..=1`, multiplied with the layer's opacity.
    pub opacity: f32,
    pub shadow: Option<Shadow>,
    /// Texture filter. `Linear` suits textures pre-scaled to the screen;
    /// `Trilinear` suits thumbnails drawn much smaller than their size.
    pub filter: ScalingFilter,
    /// Alpha mask (e.g. a reflection fading out).
    pub mask: Option<FadeMask>,
    /// Rounded corners (logical pixels) of the clip, or of the rect when
    /// there is no clip; the shadow follows them.
    pub corner_radius: f32,
}

impl SceneItem {
    pub fn texture(texture: &gdk::Texture, rect: Rect) -> Self {
        Self::new(Content::Texture(texture.clone()), rect)
    }

    pub fn color(color: gdk::RGBA, rect: Rect) -> Self {
        Self::new(Content::Color(color), rect)
    }

    fn new(content: Content, rect: Rect) -> Self {
        Self {
            content,
            rect,
            transform: None,
            clip: None,
            opacity: 1.0,
            shadow: None,
            filter: ScalingFilter::Linear,
            mask: None,
            corner_radius: 0.0,
        }
    }

    pub fn opacity(mut self, opacity: f32) -> Self {
        self.opacity = opacity.clamp(0.0, 1.0);
        self
    }

    pub fn transform(mut self, transform: gsk::Transform) -> Self {
        self.transform = Some(transform);
        self
    }

    pub fn clip(mut self, clip: Rect) -> Self {
        self.clip = Some(clip);
        self
    }

    pub fn shadow(mut self, shadow: Shadow) -> Self {
        self.shadow = Some(shadow);
        self
    }

    pub fn filter(mut self, filter: ScalingFilter) -> Self {
        self.filter = filter;
        self
    }

    pub fn mask(mut self, mask: FadeMask) -> Self {
        self.mask = Some(mask);
        self
    }

    pub fn corner_radius(mut self, radius: f32) -> Self {
        self.corner_radius = radius.max(0.0);
        self
    }
}

/// A group of items sharing one opacity. See the module docs.
#[derive(Debug, Clone, PartialEq)]
pub struct Layer {
    /// Group opacity, `0..=1`.
    pub opacity: f32,
    /// Painted over the whole viewport under the items (inside the group).
    pub fill: Option<gdk::RGBA>,
    /// Applied to the whole layer (fill and items), e.g. a 3D face. One
    /// transform for the group renders more reliably than a 3D transform
    /// on each clipped item.
    pub transform: Option<gsk::Transform>,
    /// Gaussian blur radius (logical pixels) of the whole layer, e.g. for
    /// things out of focus; `0` = sharp.
    pub blur: f32,
    pub items: Vec<SceneItem>,
}

impl Layer {
    pub fn set_transform(&mut self, transform: gsk::Transform) -> &mut Self {
        self.transform = Some(transform);
        self
    }

    pub fn set_blur(&mut self, radius: f32) -> &mut Self {
        self.blur = radius.max(0.0);
        self
    }

    pub fn push(&mut self, item: SceneItem) -> &mut Self {
        self.items.push(item);
        self
    }
}

/// Everything a canvas draws in one frame (except the clock).
#[derive(Debug, Clone)]
pub struct Scene {
    pub background: gdk::RGBA,
    pub layers: Vec<Layer>,
    /// Spare layers kept to reuse their item vectors.
    spare: Vec<Layer>,
}

impl Default for Scene {
    fn default() -> Self {
        Self {
            background: gdk::RGBA::BLACK,
            layers: Vec::new(),
            spare: Vec::new(),
        }
    }
}

impl Scene {
    pub fn new() -> Self {
        Self::default()
    }

    /// Removes every layer (keeping allocations for the next frame).
    pub fn clear(&mut self) {
        for mut layer in self.layers.drain(..) {
            layer.items.clear();
            self.spare.push(layer);
        }
    }

    /// Adds a layer on top and returns it.
    pub fn push_layer(&mut self, opacity: f32, fill: Option<gdk::RGBA>) -> &mut Layer {
        let mut layer = self.spare.pop().unwrap_or(Layer {
            opacity: 1.0,
            fill: None,
            transform: None,
            blur: 0.0,
            items: Vec::new(),
        });
        layer.opacity = opacity.clamp(0.0, 1.0);
        layer.fill = fill;
        layer.transform = None;
        layer.blur = 0.0;
        self.layers.push(layer);
        self.layers.last_mut().expect("just pushed")
    }

    /// Whether `self` draws exactly what `layers` (with `background`)
    /// did: same textures, geometry, transforms and opacities.
    pub fn same_as(&self, background: &gdk::RGBA, layers: &[Layer]) -> bool {
        self.background == *background && self.layers == layers
    }

    /// Shortcut: a fully opaque layer without fill holding one item.
    pub fn push_item(&mut self, item: SceneItem) {
        self.push_layer(1.0, None).push(item);
    }

    pub fn is_empty(&self) -> bool {
        self.layers
            .iter()
            .all(|l| l.items.is_empty() && l.fill.is_none())
    }

    /// Number of items in all layers.
    pub fn item_count(&self) -> usize {
        self.layers.iter().map(|l| l.items.len()).sum()
    }
}

/// `gsk::Transform` that applies `f` around the point (`cx`, `cy`) instead
/// of the origin, e.g. `transform_around(cx, cy, |t| t.rotate(5.0))`.
pub fn transform_around(
    cx: f32,
    cy: f32,
    f: impl FnOnce(gsk::Transform) -> gsk::Transform,
) -> gsk::Transform {
    let point = gtk::graphene::Point::new(cx, cy);
    let back = gtk::graphene::Point::new(-cx, -cy);
    f(gsk::Transform::new().translate(&point)).translate(&back)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_scene_is_detected() {
        let build = |x: f32, angle: f32| {
            let mut scene = Scene::new();
            scene.push_item(
                SceneItem::color(gdk::RGBA::WHITE, Rect::new(x, 0.0, 10.0, 10.0))
                    .transform(gsk::Transform::new().rotate(angle)),
            );
            scene
        };
        let a = build(1.0, 5.0);
        assert!(build(1.0, 5.0).same_as(&a.background, &a.layers));
        assert!(!build(2.0, 5.0).same_as(&a.background, &a.layers));
        assert!(!build(1.0, 6.0).same_as(&a.background, &a.layers));
        assert!(!build(1.0, 5.0).same_as(&gdk::RGBA::WHITE, &a.layers));
    }

    #[test]
    fn layers_are_reused() {
        let mut scene = Scene::new();
        assert!(scene.is_empty());
        let red = gdk::RGBA::new(1.0, 0.0, 0.0, 1.0);
        scene
            .push_layer(0.5, None)
            .push(SceneItem::color(red, Rect::from_size(1.0, 1.0)));
        scene.push_item(SceneItem::color(red, Rect::from_size(2.0, 2.0)).opacity(3.0));
        scene.layers[1].set_blur(-1.0);
        assert_eq!(scene.layers[1].blur, 0.0);
        scene.layers[1].set_blur(4.0);
        assert_eq!(scene.item_count(), 2);
        assert_eq!(scene.layers[1].items[0].opacity, 1.0);
        scene.clear();
        assert!(scene.is_empty());
        // The blurred layer is reused first and does not keep its blur.
        assert_eq!(scene.push_layer(1.0, None).blur, 0.0);
        let layer = scene.push_layer(2.0, Some(gdk::RGBA::BLACK));
        assert_eq!(layer.opacity, 1.0);
        assert!(layer.items.is_empty());
        assert!(!scene.is_empty());
    }

    #[test]
    fn viewport_device_size_rounds_up() {
        let vp = Viewport::new(1280.0, 800.0, 1.25);
        assert_eq!(vp.device_size(), (1600, 1000));
        let vp = Viewport::new(1366.0, 768.0, 1.5);
        assert_eq!(vp.device_size(), (2049, 1152));
    }
}
