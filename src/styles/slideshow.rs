//! Slides with a cross-fade, optionally with a slow pan/zoom. Shared by
//! Classic, Ken Burns and Photos (Windows 11), which only differ in their
//! [`SlideshowConfig`].
//!
//! A slide is one photo, or (with [`Layout::Panels`]) several photos side
//! by side or stacked so that photos whose shape does not match the screen
//! fill it without black bars.

use std::collections::VecDeque;

use anyhow::Result;
use gtk::gdk;
use rand::RngExt;

use super::{Fit, Photo, PhotoSpec, Scene, SceneItem, Style, StyleContext, Viewport};
use crate::saver::easing::{lerp, progress, Easing};
use crate::saver::geometry::{fit_rect, inset_tile, pan_zoom_rect, panel_gap, panel_layout, Rect};

/// Slow pan and zoom over a cover-fitted photo.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Motion {
    /// Zoom range; each photo goes from one end to the other (direction
    /// picked at random).
    pub zoom_min: f32,
    pub zoom_max: f32,
    /// How far the pan may go, as a fraction (`0..=1`) of the slack left by
    /// the zoom (1 = from edge to edge).
    pub pan: f32,
    pub easing: Easing,
}

/// How many photos a slide shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layout {
    /// One photo per slide, fitted with [`SlideshowConfig::fit`].
    Single,
    /// Up to `max` photos per slide, laid out by
    /// [`panel_layout`](crate::saver::geometry::panel_layout) and each one
    /// cover-fitted into its tile: the screen is always filled.
    Panels { max: usize },
}

/// Parameters of a [`Slideshow`]. Durations are for medium speed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlideshowConfig {
    pub id: &'static str,
    pub fit: Fit,
    /// Seconds each photo is fully visible.
    pub display: f64,
    /// Seconds of each cross-fade.
    pub fade: f64,
    pub fade_easing: Easing,
    /// Applied to every photo of a slide (each one moves inside its tile).
    pub motion: Option<Motion>,
    pub layout: Layout,
}

/// Each photo stays a slightly different time (± this fraction), so
/// monitors drift apart and the rhythm does not feel mechanical.
const DISPLAY_JITTER: f64 = 0.12;

/// With [`Layout::Panels`], how long to wait (seconds) for the queue to fill
/// before building a slide from fewer photos.
const WAIT_FOR_MORE: f64 = 1.5;

/// Pan/zoom path of one photo (still when `zoom` is `(1, 1)` and there is
/// no pan).
#[derive(Debug, Clone, Copy, PartialEq)]
struct Drift {
    zoom: (f32, f32),
    pan_from: (f32, f32),
    pan_to: (f32, f32),
}

impl Drift {
    const STILL: Self = Self {
        zoom: (1.0, 1.0),
        pan_from: (0.0, 0.0),
        pan_to: (0.0, 0.0),
    };

    fn random(motion: &Motion) -> Self {
        let mut rng = rand::rng();
        let zoom = if rng.random_bool(0.5) {
            (motion.zoom_min, motion.zoom_max)
        } else {
            (motion.zoom_max, motion.zoom_min)
        };
        // Start somewhere, end roughly on the opposite side.
        let mut point = || rng.random_range(-1.0f32..=1.0) * motion.pan;
        let from = (point(), point());
        let to = (
            (-from.0 + point() * 0.3).clamp(-motion.pan, motion.pan),
            (-from.1 + point() * 0.3).clamp(-motion.pan, motion.pan),
        );
        Self {
            zoom,
            pan_from: from,
            pan_to: to,
        }
    }
}

struct Tile {
    photo: Photo,
    /// Box as a fraction of the viewport (so a resize keeps the layout).
    area: Rect,
    drift: Drift,
}

impl Tile {
    fn new(photo: Photo, area: Rect) -> Self {
        Self {
            photo,
            area,
            drift: Drift::STILL,
        }
    }
}

struct Slide {
    tiles: Vec<Tile>,
    start: f64,
    /// Seconds this slide is fully visible.
    display: f64,
}

/// The slideshow style. See the module docs.
pub struct Slideshow {
    config: SlideshowConfig,
    viewport: Viewport,
    display: f64,
    fade: f64,
    current: Option<Slide>,
    /// The slide fading out under `current`.
    previous: Option<Slide>,
    /// Loaded and waiting for their turn.
    queued: VecDeque<Photo>,
    /// When the first photo arrived (the first slide waits a moment for
    /// more with panels).
    first_arrival: Option<f64>,
    /// Monitor phase (see `StyleContext::phase`), used for the first slide.
    phase: f64,
    shown: u64,
}

impl Slideshow {
    pub fn new(config: SlideshowConfig, ctx: &StyleContext) -> Self {
        Self {
            config,
            viewport: ctx.viewport,
            display: config.display / ctx.speed,
            fade: config.fade / ctx.speed,
            current: None,
            previous: None,
            queued: VecDeque::new(),
            first_arrival: None,
            phase: ctx.phase,
            shown: 0,
        }
    }

    /// The boxed style, for the registry.
    pub fn boxed(config: SlideshowConfig, ctx: &StyleContext) -> Result<Box<dyn Style>> {
        Ok(Box::new(Self::new(config, ctx)))
    }

    /// Photos kept in the queue.
    fn capacity(&self) -> usize {
        match self.config.layout {
            Layout::Single => 1,
            Layout::Panels { max } => max.max(1),
        }
    }

    /// Takes the photos of the next slide from the queue.
    fn take_tiles(&mut self) -> Vec<Tile> {
        let whole = Rect::from_size(1.0, 1.0);
        let Layout::Panels { max } = self.config.layout else {
            return self
                .queued
                .pop_front()
                .map(|photo| Tile::new(photo, whole))
                .into_iter()
                .collect();
        };
        // The same photo twice on screen looks broken (it happens when the
        // source has fewer photos than the queue): hide repeats from the
        // layout by giving them no valid size.
        let aspects: Vec<f32> = self
            .queued
            .iter()
            .enumerate()
            .map(|(i, photo)| {
                let repeat = self.queued.iter().take(i).any(|p| p.path == photo.path);
                if repeat {
                    f32::NAN
                } else {
                    photo.width() / photo.height()
                }
            })
            .collect();
        let viewport = self.viewport.rect();
        let Some(panel) = panel_layout(&aspects, viewport, max) else {
            return self
                .queued
                .pop_front()
                .map(|photo| Tile::new(photo, whole))
                .into_iter()
                .collect();
        };
        if panel.photos.len() > 1 {
            log::debug!(
                "{}: {} photos ({:?}), {:.0}% cropped",
                self.config.id,
                panel.photos.len(),
                panel.direction,
                panel.crop * 100.0
            );
        }
        let mut tiles = Vec::with_capacity(panel.photos.len());
        // Remove from the back so the earlier indices stay valid.
        for (&index, rect) in panel.photos.iter().zip(&panel.rects).rev() {
            let Some(photo) = self.queued.remove(index) else {
                continue;
            };
            let area = Rect::new(
                rect.x / viewport.width,
                rect.y / viewport.height,
                rect.width / viewport.width,
                rect.height / viewport.height,
            );
            tiles.push(Tile::new(photo, area));
        }
        tiles.reverse();
        tiles
    }

    fn slide(&mut self, mut tiles: Vec<Tile>, start: f64) -> Slide {
        let mut rng = rand::rng();
        let mut display =
            self.display * rng.random_range(1.0 - DISPLAY_JITTER..=1.0 + DISPLAY_JITTER);
        if self.shown == 0 {
            // Stagger monitors: with two screens the second one changes half a
            // period after the first, with three every third of a period…
            display *= 0.5 + self.phase;
        }
        self.shown += 1;
        if let Some(motion) = &self.config.motion {
            // Each photo of the slide moves on its own.
            for tile in &mut tiles {
                tile.drift = Drift::random(motion);
            }
        }
        Slide {
            tiles,
            start,
            display,
        }
    }

    /// Pushes the items of `slide` at `now` into `layer`.
    fn draw(&self, slide: &Slide, now: f64, layer: &mut crate::saver::scene::Layer) {
        let viewport = self.viewport.rect();
        let gap = panel_gap(viewport.height);
        for tile in &slide.tiles {
            let tile_box = Rect::new(
                tile.area.x * viewport.width,
                tile.area.y * viewport.height,
                tile.area.width * viewport.width,
                tile.area.height * viewport.height,
            );
            // A thin line of background between photos that share a slide.
            let tile_box = inset_tile(tile_box, viewport, gap);
            let rect = self.rect(slide, tile, tile_box, now);
            let mut item = SceneItem::texture(&tile.photo.texture, rect);
            if slide.tiles.len() > 1 {
                item = item.clip(tile_box);
            }
            layer.push(item);
        }
    }

    /// Where the photo of `tile` is drawn at `now`, inside `tile_box`.
    fn rect(&self, slide: &Slide, tile: &Tile, tile_box: Rect, now: f64) -> Rect {
        let viewport = tile_box;
        let (w, h) = (tile.photo.width(), tile.photo.height());
        let drift = &tile.drift;
        match (self.config.layout, self.config.motion) {
            (Layout::Panels { .. }, None) => fit_rect(w, h, viewport, Fit::Cover),
            (Layout::Single, None) => fit_rect(w, h, viewport, self.config.fit),
            (_, Some(motion)) => {
                // The motion spans the fade in, the display and the fade out.
                let duration = slide.display + 2.0 * self.fade;
                let t = motion.easing.apply(progress(now, slide.start, duration));
                let f = |a: f32, b: f32| lerp(f64::from(a), f64::from(b), t) as f32;
                pan_zoom_rect(
                    w,
                    h,
                    viewport,
                    f(drift.zoom.0, drift.zoom.1),
                    f(drift.pan_from.0, drift.pan_to.0),
                    f(drift.pan_from.1, drift.pan_to.1),
                )
            }
        }
    }
}

impl Style for Slideshow {
    fn id(&self) -> &'static str {
        self.config.id
    }

    fn photo_spec(&self) -> PhotoSpec {
        match self.config.layout {
            // Whole photos at screen size (a portrait in a column still gets
            // the full screen height), a bit larger when they zoom in.
            Layout::Panels { .. } => PhotoSpec {
                fit: Fit::Contain,
                scale: self.config.motion.map_or(1.0, |m| m.zoom_max.max(1.0)),
            },
            Layout::Single => PhotoSpec {
                fit: self.config.fit,
                scale: 1.0,
            },
        }
    }

    fn photos_needed(&self, _now: f64) -> usize {
        self.capacity().saturating_sub(self.queued.len())
    }

    fn on_photo(&mut self, photo: Photo, now: f64) -> Result<()> {
        // Extra photos (e.g. after a fallback) are dropped.
        if self.queued.len() < self.capacity() {
            self.queued.push_back(photo);
            self.first_arrival.get_or_insert(now);
        }
        Ok(())
    }

    fn advance(&mut self, now: f64, scene: &mut Scene) -> Result<()> {
        // The first photo fades in from black; the next ones cross-fade once
        // the current one has been shown long enough.
        let due_at = match &self.current {
            None => self.first_arrival,
            Some(_) if self.previous.is_some() => None,
            Some(current) => Some(current.start + self.fade + current.display),
        };
        let ready = !self.queued.is_empty()
            && due_at.is_some_and(|due| {
                now >= due && (self.queued.len() >= self.capacity() || now >= due + WAIT_FOR_MORE)
            });
        if ready {
            let tiles = self.take_tiles();
            let next = self.slide(tiles, now);
            self.previous = self.current.replace(next);
        }
        if let (Some(_), Some(current)) = (&self.previous, &self.current) {
            if now >= current.start + self.fade {
                self.previous = None;
            }
        }

        scene.clear();
        scene.background = gdk::RGBA::BLACK;
        if let Some(previous) = &self.previous {
            self.draw(previous, now, scene.push_layer(1.0, None));
        }
        if let Some(current) = &self.current {
            let t = self
                .config
                .fade_easing
                .apply(progress(now, current.start, self.fade)) as f32;
            // Inside the group, the black fill hides the outgoing photo where
            // the incoming one is letterboxed: a true cross-fade.
            let fill = self.previous.as_ref().map(|_| scene.background);
            self.draw(current, now, scene.push_layer(t, fill));
        }
        Ok(())
    }

    fn resize(&mut self, viewport: Viewport) -> Result<()> {
        self.viewport = viewport;
        Ok(())
    }
}
