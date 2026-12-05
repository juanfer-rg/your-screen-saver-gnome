//! Small helpers shared by the multi-photo styles (Stage 3).

use std::collections::VecDeque;

use gtk::gdk;
use rand::{Rng, RngExt};

use super::{Photo, Scene};
use crate::saver::easing::{progress, Easing};
use crate::saver::geometry::Rect;
use crate::saver::scene::{transform_around, SceneItem, Shadow};

/// Photos that arrived and wait for their turn, at most `capacity` of them
/// (extra ones are dropped, so memory stays bounded).
#[derive(Debug, Default)]
pub struct PhotoQueue {
    photos: VecDeque<Photo>,
    capacity: usize,
}

impl PhotoQueue {
    pub fn new(capacity: usize) -> Self {
        Self {
            photos: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    pub fn len(&self) -> usize {
        self.photos.len()
    }

    pub fn is_empty(&self) -> bool {
        self.photos.is_empty()
    }

    /// How many more photos fit.
    pub fn missing(&self) -> usize {
        self.capacity.saturating_sub(self.photos.len())
    }

    /// Keeps `photo` if there is room; returns whether it was kept.
    pub fn push(&mut self, photo: Photo) -> bool {
        if self.photos.len() < self.capacity {
            self.photos.push_back(photo);
            true
        } else {
            false
        }
    }

    pub fn pop(&mut self) -> Option<Photo> {
        self.photos.pop_front()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Photo> {
        self.photos.iter()
    }

    /// The photo with the most pixels (the sharpest for a large box).
    pub fn pop_largest(&mut self) -> Option<Photo> {
        let pixels = |p: &Photo| p.width() * p.height();
        let index = (0..self.photos.len())
            .max_by(|&a, &b| pixels(&self.photos[a]).total_cmp(&pixels(&self.photos[b])))?;
        self.photos.remove(index)
    }

    /// The first photo for which `shown` is false (so the same photo does
    /// not appear twice on screen when the source has enough photos), or
    /// the first one.
    pub fn pop_unlike(&mut self, shown: impl Fn(&Photo) -> bool) -> Option<Photo> {
        let index = self.photos.iter().position(|p| !shown(p)).unwrap_or(0);
        self.photos.remove(index)
    }
}

/// `0..=1` fade-in of something that appeared at `start`.
pub fn fade_in(now: f64, start: f64, duration: f64) -> f32 {
    Easing::InOutSine.apply(progress(now, start, duration)) as f32
}

/// Picks, among `tries` random points from `sample`, the one farthest from
/// every point in `recent` (all coordinates in the same units), so new
/// things do not pile up on the last ones.
pub fn spread_point<R: Rng + ?Sized>(
    rng: &mut R,
    tries: usize,
    recent: &[(f32, f32)],
    mut sample: impl FnMut(&mut R) -> (f32, f32),
) -> (f32, f32) {
    let mut best = sample(rng);
    let distance = |p: (f32, f32)| {
        recent
            .iter()
            .map(|q| (p.0 - q.0).powi(2) + (p.1 - q.1).powi(2))
            .fold(f32::INFINITY, f32::min)
    };
    let mut best_distance = distance(best);
    for _ in 1..tries {
        let candidate = sample(rng);
        let d = distance(candidate);
        if d > best_distance {
            best = candidate;
            best_distance = d;
        }
    }
    best
}

/// A random value in `-amount..=amount`.
pub fn jitter<R: Rng + ?Sized>(rng: &mut R, amount: f32) -> f32 {
    if amount > 0.0 {
        rng.random_range(-amount..=amount)
    } else {
        0.0
    }
}

/// Size (`width`, `height`) of a photo with aspect `aspect` (width / height)
/// whose longest side is `long`.
pub fn size_by_long_side(aspect: f32, long: f32) -> (f32, f32) {
    if !aspect.is_finite() || aspect <= 0.0 {
        return (long, long);
    }
    if aspect >= 1.0 {
        (long, long / aspect)
    } else {
        (long * aspect, long)
    }
}

/// A photo in a white (or paper-coloured) frame, as several scene items
/// that share one transform: the frame with its shadow, then the photo
/// cover-fitted into `window` (in the same coordinates as `frame`), then
/// the optional tint and fog.
pub struct FramedPhoto<'a> {
    pub photo: &'a Photo,
    pub frame: Rect,
    pub window: Rect,
    pub frame_color: gdk::RGBA,
    /// Degrees, around the frame's centre.
    pub rotation: f32,
    /// Extra scale around the frame's centre.
    pub scale: f32,
    /// Extra translation (logical pixels), applied last.
    pub offset: (f32, f32),
    pub shadow: Option<Shadow>,
    /// Drawn over the photo (e.g. a warm vintage tint).
    pub tint: Option<gdk::RGBA>,
    /// Drawn over the whole frame (e.g. the background colour, half
    /// transparent, so far cards fade into it). Unlike an opacity, cards
    /// behind stay hidden.
    pub fog: Option<gdk::RGBA>,
}

impl FramedPhoto<'_> {
    /// The scene items, bottom to top.
    pub fn items(&self) -> impl Iterator<Item = SceneItem> {
        let (cx, cy) = self.frame.center();
        let (rotation, scale, offset) = (self.rotation, self.scale, self.offset);
        let transform = transform_around(cx, cy, |t| {
            t.translate(&gtk::graphene::Point::new(offset.0, offset.1))
                .rotate(rotation)
                .scale(scale, scale)
        });
        let photo_rect = crate::saver::geometry::fit_rect(
            self.photo.width(),
            self.photo.height(),
            self.window,
            crate::saver::geometry::Fit::Cover,
        );
        let mut frame = SceneItem::color(self.frame_color, self.frame).transform(transform.clone());
        if let Some(shadow) = self.shadow {
            frame = frame.shadow(shadow);
        }
        let photo = SceneItem::texture(&self.photo.texture, photo_rect)
            .clip(self.window)
            .transform(transform.clone())
            .filter(gtk::gsk::ScalingFilter::Trilinear);
        let tint = self
            .tint
            .map(|color| SceneItem::color(color, self.window).transform(transform.clone()));
        let fog = self
            .fog
            .map(|color| SceneItem::color(color, self.frame).transform(transform));
        [Some(frame), Some(photo), tint, fog].into_iter().flatten()
    }

    /// Adds the items to `scene` in a layer of their own, so `opacity`
    /// fades the framed photo as a whole.
    pub fn draw(&self, scene: &mut Scene, opacity: f32) {
        let layer = scene.push_layer(opacity, None);
        for item in self.items() {
            layer.push(item);
        }
    }
}

#[cfg(test)]
pub mod sim {
    //! A tiny stand-in for the engine (`saver::player`) to drive styles in
    //! unit tests: photos arrive a few frames after they are requested, and
    //! weak references tell which textures are still alive.

    use std::collections::VecDeque;
    use std::path::Path;
    use std::sync::Arc;

    use glib::prelude::*;
    use gtk::{gdk, glib};

    use super::super::{create, Photo, Scene, Style, StyleContext, Viewport};

    /// Aspect ratios cycled through by the fake photos.
    const ASPECTS: [(i32, i32); 6] = [(30, 20), (20, 30), (32, 18), (20, 20), (45, 15), (24, 32)];

    /// A small solid photo (`id` picks its shape and gives a unique path).
    pub fn photo(id: usize) -> Photo {
        let (w, h) = ASPECTS[id % ASPECTS.len()];
        let bytes = glib::Bytes::from_owned(vec![200u8; (w * h * 4) as usize]);
        let texture =
            gdk::MemoryTexture::new(w, h, gdk::MemoryFormat::R8g8b8a8, &bytes, (w * 4) as usize);
        let path: Arc<Path> = Arc::from(Path::new(&format!("/photos/{id}.jpg")));
        Photo::new(texture.upcast(), path)
    }

    pub struct Sim {
        pub style: Box<dyn Style>,
        pub scene: Scene,
        pub now: f64,
        /// (arrival time, photo)
        in_flight: VecDeque<(f64, Photo)>,
        weak: Vec<glib::WeakRef<gdk::Texture>>,
        pub delivered: usize,
        /// Most textures alive at once (not counting the ones in flight).
        pub max_alive: usize,
        /// Frames whose scene had no items, after the first photo arrived.
        pub empty_frames: usize,
        /// Photos available; `None` = unlimited.
        pub limit: Option<usize>,
    }

    impl Sim {
        pub fn new(id: &str, viewport: Viewport, speed: f64) -> Self {
            let ctx = StyleContext::new(viewport, speed);
            let style = create(id, &ctx);
            assert_eq!(style.id(), id, "style {id} was not created");
            Self {
                style,
                scene: Scene::new(),
                now: 0.0,
                in_flight: VecDeque::new(),
                weak: Vec::new(),
                delivered: 0,
                max_alive: 0,
                empty_frames: 0,
                limit: None,
            }
        }

        /// Textures still referenced by the style or its scene.
        pub fn alive(&self) -> usize {
            self.weak.iter().filter(|w| w.upgrade().is_some()).count()
        }

        /// Runs frames of `dt` seconds for `seconds`.
        pub fn run(&mut self, seconds: f64, dt: f64) {
            let end = self.now + seconds;
            while self.now < end {
                self.frame();
                self.now += dt;
            }
        }

        pub fn frame(&mut self) {
            let now = self.now;
            while self.in_flight.front().is_some_and(|(t, _)| *t <= now) {
                let (_, photo) = self.in_flight.pop_front().unwrap();
                self.style.on_photo(photo, now).unwrap();
            }
            let wanted = self
                .style
                .photos_needed(now)
                .saturating_sub(self.in_flight.len())
                .min(4);
            for _ in 0..wanted {
                if self.limit.is_some_and(|limit| self.delivered >= limit) {
                    break;
                }
                let photo = photo(self.delivered);
                self.weak.push(photo.texture.downgrade());
                self.delivered += 1;
                self.in_flight.push_back((now + 0.1, photo));
            }
            self.style.advance(now, &mut self.scene).unwrap();
            if self.delivered > 0 && now > 2.0 && self.scene.item_count() == 0 {
                self.empty_frames += 1;
            }
            let alive = self.alive_excluding_in_flight();
            self.max_alive = self.max_alive.max(alive);
        }

        fn alive_excluding_in_flight(&self) -> usize {
            self.alive().saturating_sub(self.in_flight.len())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::SeedableRng;

    #[test]
    fn queue_is_bounded() {
        let mut queue = PhotoQueue::new(2);
        assert_eq!(queue.missing(), 2);
        assert!(queue.push(sim::photo(0)));
        assert!(queue.push(sim::photo(1)));
        assert!(!queue.push(sim::photo(2)));
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.missing(), 0);
        let first = queue.pop_unlike(|p| p.path.ends_with("0.jpg")).unwrap();
        assert!(first.path.ends_with("1.jpg"));
        // Every photo is "shown": the first one comes out anyway.
        let next = queue.pop_unlike(|_| true).unwrap();
        assert!(next.path.ends_with("0.jpg"));
        assert!(queue.is_empty());
    }

    #[test]
    fn spread_point_avoids_recent() {
        let mut rng = rand::rngs::StdRng::seed_from_u64(7);
        let recent = [(0.0, 0.0)];
        for _ in 0..20 {
            let p = spread_point(&mut rng, 8, &recent, |r| {
                (r.random_range(0.0..1.0), r.random_range(0.0..1.0))
            });
            // With 8 tries, a point very close to the corner is unlikely.
            assert!(p.0 + p.1 > 0.3, "{p:?}");
        }
    }

    #[test]
    fn long_side_sizes() {
        assert_eq!(size_by_long_side(2.0, 100.0), (100.0, 50.0));
        assert_eq!(size_by_long_side(0.5, 100.0), (50.0, 100.0));
        assert_eq!(size_by_long_side(f32::NAN, 10.0), (10.0, 10.0));
    }
}
