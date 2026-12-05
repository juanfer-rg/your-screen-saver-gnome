//! `SaverCanvas`: a widget that draws a [`Scene`] (plus the clock) with GSK
//! render nodes. Animation is driven from outside through
//! `add_tick_callback` (see [`super::player`]): every frame the style
//! rebuilds the scene and the canvas only calls `queue_draw`, never
//! `queue_resize`, so there is no relayout per frame.

use std::cell::{Cell, RefCell, RefMut};

use gtk::prelude::*;
use gtk::subclass::prelude::*;
use gtk::{gdk, glib, graphene, gsk};

use super::clock::Clock;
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
            let faded = opacity < 1.0;
            if faded {
                snapshot.push_opacity(f64::from(opacity));
            }

            draw_scene(snapshot, &self.scene.borrow(), width, height);

            self.draw_warm_up(snapshot);
            if let Some(clock) = &*self.clock.borrow() {
                clock.snapshot(snapshot, width, height);
            }
            if faded {
                snapshot.pop();
            }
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
        for item in &layer.items {
            draw_item(snapshot, item);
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

fn draw_item(snapshot: &gtk::Snapshot, item: &SceneItem) {
    if item.opacity <= 0.0 || item.rect.width <= 0.0 || item.rect.height <= 0.0 {
        return;
    }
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
        Content::Texture(texture) => snapshot.append_scaled_texture(texture, item.filter, &rect),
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
    pub fn update_clock(&self) {
        let height = self.height() as f32;
        if let Some(clock) = &mut *self.imp().clock.borrow_mut() {
            clock.update(height);
        }
    }

    /// Uploads `texture` to the GPU ahead of time (see [`WARM_UP_FRAMES`]).
    pub fn warm_up(&self, texture: &gdk::Texture) {
        self.imp()
            .warm_up
            .borrow_mut()
            .push((texture.clone(), WARM_UP_FRAMES));
    }

    /// Drops every texture reference (scene and warm-up list).
    pub fn release(&self) {
        let imp = self.imp();
        *imp.scene.borrow_mut() = Scene::new();
        imp.warm_up.borrow_mut().clear();
    }
}
