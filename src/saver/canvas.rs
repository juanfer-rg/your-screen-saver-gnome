//! `SaverCanvas`: a widget that draws a [`Scene`] (plus the clock) with GSK
//! render nodes. Animation is driven from outside through
//! `add_tick_callback` (see [`super::player`]): every frame the style
//! rebuilds the scene and the canvas only calls `queue_draw`, never
//! `queue_resize`, so there is no relayout per frame.

use std::cell::{Cell, Ref, RefCell, RefMut};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

use super::clock::Clock;
use super::geometry::Rect;
use super::scene::{Content, Scene, SceneItem};

/// Frames a freshly delivered texture is drawn (invisibly) before the style
/// shows it, so the GPU upload does not land on the first frame of a fade.
const WARM_UP_FRAMES: u8 = 2;

mod imp {
    use super::*;

    #[derive(Default)]
    pub struct SaverCanvas {
        pub scene: RefCell<Scene>,
        pub clock: RefCell<Option<Clock>>,
        /// Global opacity (fade in / fade out of the whole screensaver).
        pub opacity: Cell<f32>,
        pub warm_up: RefCell<Vec<(gdk::Texture, u8)>>,
        /// Microseconds the last `snapshot` took (debug statistics only).
        pub snapshot_us: Cell<u64>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for SaverCanvas {
        const NAME: &'static str = "YssSaverCanvas";
        type Type = super::SaverCanvas;
        type ParentType = gtk::Widget;
    }

    impl ObjectImpl for SaverCanvas {
        fn constructed(&self) {
            self.parent_constructed();
            self.opacity.set(1.0);
            let obj = self.obj();
            obj.set_hexpand(true);
            obj.set_vexpand(true);
            obj.set_can_target(true);
            obj.set_focusable(true);
        }
    }

    impl WidgetImpl for SaverCanvas {
        fn snapshot(&self, snapshot: &gtk::Snapshot) {
            let obj = self.obj();
            let (width, height) = (obj.width() as f32, obj.height() as f32);
            if width <= 0.0 || height <= 0.0 {
                return;
            }
            let opacity = self.opacity.get();
            if opacity <= 0.0 {
                return;
            }
            let started = std::time::Instant::now();
            let faded = opacity < 1.0;
            if faded {
                snapshot.push_opacity(f64::from(opacity));
            }

            let device_scale = obj
                .native()
                .and_then(|native| native.surface())
                .map_or(1.0, |surface| surface.scale());
            draw_scene_scaled(
                snapshot,
                &self.scene.borrow(),
                width,
                height,
                device_scale as f32,
            );

            self.draw_warm_up(snapshot);
            if let Some(clock) = &*self.clock.borrow() {
                clock.snapshot(snapshot, width, height);
            }
            if faded {
                snapshot.pop();
            }
            self.snapshot_us.set(started.elapsed().as_micros() as u64);
        }
    }

    impl SaverCanvas {
        fn draw_warm_up(&self, snapshot: &gtk::Snapshot) {
            let mut warm_up = self.warm_up.borrow_mut();
            if warm_up.is_empty() {
                return;
            }
            let pixel = graphene::Rect::new(0.0, 0.0, 1.0, 1.0);
            snapshot.push_opacity(0.01);
            for (texture, _) in warm_up.iter() {
                snapshot.append_scaled_texture(texture, gsk::ScalingFilter::Linear, &pixel);
            }
            snapshot.pop();
            warm_up.retain_mut(|(_, frames)| {
                *frames = frames.saturating_sub(1);
                *frames > 0
            });
        }
    }
}

/// Draws `scene` (background and layers, not the clock) on a `width` ×
/// `height` area. Public so tools can render a scene off screen.
pub fn draw_scene(snapshot: &gtk::Snapshot, scene: &Scene, width: f32, height: f32) {
    draw_scene_scaled(snapshot, scene, width, height, 1.0);
}

/// [`draw_scene`] on a surface with `device_scale` device pixels per
/// logical pixel (used to pick the cheapest texture filter that looks the
/// same, see [`effective_filter`]).
pub fn draw_scene_scaled(
    snapshot: &gtk::Snapshot,
    scene: &Scene,
    width: f32,
    height: f32,
    device_scale: f32,
) {
    let bounds = graphene::Rect::new(0.0, 0.0, width, height);
    snapshot.append_color(&scene.background, &bounds);
    for layer in &scene.layers {
        if layer.opacity <= 0.0 {
            continue;
        }
        let grouped = layer.opacity < 1.0;
        if grouped {
            snapshot.push_opacity(f64::from(layer.opacity));
        }
        if let Some(transform) = &layer.transform {
            snapshot.save();
            snapshot.transform(Some(transform));
        }
        let blurred = layer.blur > 0.0;
        if blurred {
            snapshot.push_blur(f64::from(layer.blur));
        }
        if let Some(fill) = &layer.fill {
            snapshot.append_color(fill, &bounds);
        }
        let layer_scale = device_scale
            * layer
                .transform
                .as_ref()
                .map_or(Some(1.0), transform_scale)
                .unwrap_or(0.0);
        for item in &layer.items {
            draw_item(snapshot, item, layer_scale);
        }
        if blurred {
            snapshot.pop();
        }
        if layer.transform.is_some() {
            snapshot.restore();
        }
        if grouped {
            snapshot.pop();
        }
    }
}

/// How much `transform` scales areas, as a linear factor; `None` for 3D
/// transforms (perspective), whose on-screen size varies across the item.
fn transform_scale(transform: &gsk::Transform) -> Option<f32> {
    if transform.category() < gsk::TransformCategory::_2d {
        return None;
    }
    let (xx, yx, xy, yy, _, _) = transform.to_2d();
    Some((xx * yy - yx * xy).abs().sqrt())
}

/// Texture filter actually used: `Trilinear` (mipmaps) only pays off when a
/// texture is drawn at less than half its size. Otherwise `Linear` looks
/// the same and spares GSK the mipmap chain, which costed a lot of CPU in
/// the thumbnail styles. `drawn_px` is the drawn width in device pixels, or
/// `None` when unknown (3D transforms): then the request is kept.
pub fn effective_filter(
    requested: gsk::ScalingFilter,
    texture_px: f32,
    drawn_px: Option<f32>,
) -> gsk::ScalingFilter {
    match (requested, drawn_px) {
        (gsk::ScalingFilter::Trilinear, Some(drawn)) if drawn >= texture_px * 0.5 => {
            gsk::ScalingFilter::Linear
        }
        _ => requested,
    }
}

/// `item` with its transform applied to its geometry, when the transform is
/// only a scale (positive) and a translation; `None` otherwise.
///
/// GSK draws a clipped or rounded item under a transform node through an
/// offscreen image, every frame. Without the node it draws it directly:
/// in Photo Wall that halved the rendering cost.
fn bake_affine(item: &SceneItem) -> Option<SceneItem> {
    let transform = item.transform.as_ref()?;
    if transform.category() < gsk::TransformCategory::_2dAffine {
        return None;
    }
    let (sx, sy, dx, dy) = transform.to_affine();
    if !(sx > 0.0 && sy > 0.0) {
        return None;
    }
    let map = |r: Rect| Rect::new(r.x * sx + dx, r.y * sy + dy, r.width * sx, r.height * sy);
    let point = |(x, y): (f32, f32)| (x * sx + dx, y * sy + dy);
    let uniform = (sx * sy).sqrt();
    let mut baked = item.clone();
    baked.transform = None;
    baked.rect = map(item.rect);
    baked.clip = item.clip.map(map);
    baked.corner_radius = item.corner_radius * sx.min(sy);
    if let Some(shadow) = &mut baked.shadow {
        shadow.dx *= sx;
        shadow.dy *= sy;
        shadow.blur *= uniform;
        shadow.spread *= uniform;
    }
    if let Some(mask) = &mut baked.mask {
        mask.start = point(mask.start);
        mask.end = point(mask.end);
    }
    Some(baked)
}

/// Draws one item; `scale` is device pixels per item unit before the item's
/// own transform (0 = unknown).
fn draw_item(snapshot: &gtk::Snapshot, item: &SceneItem, scale: f32) {
    if item.opacity <= 0.0 || item.rect.width <= 0.0 || item.rect.height <= 0.0 {
        return;
    }
    let baked = bake_affine(item);
    let item = baked.as_ref().unwrap_or(item);
    let rect = item.rect.to_graphene();
    snapshot.save();
    if let Some(transform) = &item.transform {
        snapshot.transform(Some(transform));
    }
    let faded = item.opacity < 1.0;
    if faded {
        snapshot.push_opacity(f64::from(item.opacity));
    }
    // The shadow goes outside the clip, so it is drawn first.
    if let Some(shadow) = &item.shadow {
        let outline = gsk::RoundedRect::from_rect(rect, item.corner_radius);
        snapshot.append_outset_shadow(
            &outline,
            &shadow.color,
            shadow.dx,
            shadow.dy,
            shadow.spread,
            shadow.blur,
        );
    }
    let clipped = if item.corner_radius > 0.0 {
        let area = item.clip.unwrap_or(item.rect).to_graphene();
        snapshot.push_rounded_clip(&gsk::RoundedRect::from_rect(area, item.corner_radius));
        true
    } else if let Some(clip) = &item.clip {
        snapshot.push_clip(&clip.to_graphene());
        true
    } else {
        false
    };
    if let Some(mask) = &item.mask {
        // The mask is recorded first, then the source, each ending at a pop.
        snapshot.push_mask(gsk::MaskMode::Alpha);
        let bounds = item.clip.unwrap_or(item.rect).to_graphene();
        let stop = |offset: f32, alpha: f32| {
            gsk::ColorStop::new(offset, gdk::RGBA::new(0.0, 0.0, 0.0, alpha))
        };
        snapshot.append_linear_gradient(
            &bounds,
            &graphene::Point::new(mask.start.0, mask.start.1),
            &graphene::Point::new(mask.end.0, mask.end.1),
            &[stop(0.0, mask.from), stop(1.0, mask.to)],
        );
        snapshot.pop();
    }
    match &item.content {
        Content::Texture(texture) => {
            let item_scale = item.transform.as_ref().map_or(Some(1.0), transform_scale);
            let drawn = item_scale
                .map(|s| s * scale * item.rect.width)
                .filter(|_| scale > 0.0);
            let filter = effective_filter(item.filter, texture.width() as f32, drawn);
            snapshot.append_scaled_texture(texture, filter, &rect)
        }
        Content::Color(color) => snapshot.append_color(color, &rect),
    }
    if item.mask.is_some() {
        snapshot.pop();
    }
    if clipped {
        snapshot.pop();
    }
    if faded {
        snapshot.pop();
    }
    snapshot.restore();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_and_translation_are_baked_into_the_item() {
        use super::super::scene::{FadeMask, Shadow};
        let t = gsk::Transform::new()
            .translate(&graphene::Point::new(10.0, 20.0))
            .scale(2.0, 2.0);
        let item = SceneItem::color(gdk::RGBA::BLACK, Rect::new(1.0, 2.0, 3.0, 4.0))
            .transform(t)
            .clip(Rect::new(0.0, 0.0, 2.0, 2.0))
            .corner_radius(1.5)
            .shadow(Shadow::soft(4.0, 1.0, 0.5))
            .mask(FadeMask::vertical(0.0, 4.0, 1.0, 0.0));
        let baked = bake_affine(&item).unwrap();
        assert!(baked.transform.is_none());
        assert_eq!(baked.rect, Rect::new(12.0, 24.0, 6.0, 8.0));
        assert_eq!(baked.clip, Some(Rect::new(10.0, 20.0, 4.0, 4.0)));
        assert_eq!(baked.corner_radius, 3.0);
        let shadow = baked.shadow.unwrap();
        assert_eq!((shadow.dy, shadow.blur), (2.0, 8.0));
        assert_eq!(baked.mask.unwrap().end, (10.0, 28.0));
        // Rotations and flips keep their transform node.
        let rotated = item.clone().transform(gsk::Transform::new().rotate(10.0));
        assert!(bake_affine(&rotated).is_none());
        let flipped = item
            .clone()
            .transform(gsk::Transform::new().scale(-1.0, 1.0));
        assert!(bake_affine(&flipped).is_none());
        // An identity transform just goes away.
        let same = bake_affine(&item.clone().transform(gsk::Transform::new())).unwrap();
        assert_eq!(same.rect, item.rect);
        assert!(same.transform.is_none());
    }

    #[test]
    fn trilinear_only_when_minified_below_half() {
        use gsk::ScalingFilter::{Linear, Trilinear};
        assert_eq!(effective_filter(Trilinear, 400.0, Some(400.0)), Linear);
        assert_eq!(effective_filter(Trilinear, 400.0, Some(200.0)), Linear);
        assert_eq!(effective_filter(Trilinear, 400.0, Some(150.0)), Trilinear);
        assert_eq!(effective_filter(Trilinear, 400.0, None), Trilinear);
        assert_eq!(effective_filter(Linear, 400.0, Some(10.0)), Linear);
    }

    #[test]
    fn transform_scale_of_rotations_and_3d() {
        let t = gsk::Transform::new().rotate(30.0).scale(0.5, 0.5);
        assert!((transform_scale(&t).unwrap() - 0.5).abs() < 1e-4);
        let p = gsk::Transform::new().perspective(500.0);
        assert_eq!(transform_scale(&p), None);
    }
}

glib::wrapper! {
    pub struct SaverCanvas(ObjectSubclass<imp::SaverCanvas>)
        @extends gtk::Widget,
        @implements gtk::Accessible, gtk::Buildable, gtk::ConstraintTarget;
}

impl Default for SaverCanvas {
    fn default() -> Self {
        Self::new()
    }
}

impl SaverCanvas {
    pub fn new() -> Self {
        glib::Object::new()
    }

    /// The scene, for the style to rebuild. Call `queue_draw` afterwards.
    /// The scene as the style left it.
    pub fn scene(&self) -> Ref<'_, Scene> {
        self.imp().scene.borrow()
    }

    pub fn scene_mut(&self) -> RefMut<'_, Scene> {
        self.imp().scene.borrow_mut()
    }

    /// Global opacity of everything drawn (0 = transparent window).
    pub fn set_master_opacity(&self, opacity: f32) {
        self.imp().opacity.set(opacity.clamp(0.0, 1.0));
    }

    pub fn master_opacity(&self) -> f32 {
        self.imp().opacity.get()
    }

    /// Shows (or hides with `None`) the clock overlay.
    pub fn set_clock(&self, clock: Option<Clock>) {
        self.imp().clock.replace(clock);
    }

    /// Updates the clock text and size if needed.
    /// Returns whether the clock changed (and needs drawing).
    pub fn update_clock(&self) -> bool {
        let height = self.height() as f32;
        self.imp()
            .clock
            .borrow_mut()
            .as_mut()
            .is_some_and(|clock| clock.update(height))
    }

    /// Whether freshly delivered textures still wait for their warm-up draw.
    pub fn warming_up(&self) -> bool {
        !self.imp().warm_up.borrow().is_empty()
    }

    /// Uploads `texture` to the GPU ahead of time (see [`WARM_UP_FRAMES`]).
    pub fn warm_up(&self, texture: &gdk::Texture) {
        self.imp()
            .warm_up
            .borrow_mut()
            .push((texture.clone(), WARM_UP_FRAMES));
    }

    /// Microseconds the last frame's `snapshot` took (only measured while
    /// debug logging is on).
    pub fn snapshot_us(&self) -> u64 {
        self.imp().snapshot_us.get()
    }

    /// Drops every texture reference (scene and warm-up list).
    pub fn release(&self) {
        let imp = self.imp();
        *imp.scene.borrow_mut() = Scene::new();
        imp.warm_up.borrow_mut().clear();
    }
}
