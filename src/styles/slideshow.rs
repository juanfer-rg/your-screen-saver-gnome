//! One photo at a time with a cross-fade, optionally with a slow pan/zoom.
//! Shared by Classic, Ken Burns and Photos (Windows 11), which only differ
//! in their [`SlideshowConfig`].

use anyhow::Result;
use gtk::gdk;
use rand::RngExt;

use super::{Fit, Photo, PhotoSpec, Scene, SceneItem, Style, StyleContext, Viewport};
use crate::saver::easing::{lerp, progress, Easing};
use crate::saver::geometry::{fit_rect, pan_zoom_rect, Rect};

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
    pub motion: Option<Motion>,
}

/// Each photo stays a slightly different time (± this fraction), so
/// monitors drift apart and the rhythm does not feel mechanical.
const DISPLAY_JITTER: f64 = 0.12;

struct Slide {
    photo: Photo,
    start: f64,
    /// Seconds this slide is fully visible.
    display: f64,
    zoom: (f32, f32),
    pan_from: (f32, f32),
    pan_to: (f32, f32),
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
    /// Loaded and waiting for its turn.
    queued: Option<Photo>,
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
            queued: None,
            phase: ctx.phase,
            shown: 0,
        }
    }

    /// The boxed style, for the registry.
    pub fn boxed(config: SlideshowConfig, ctx: &StyleContext) -> Result<Box<dyn Style>> {
        Ok(Box::new(Self::new(config, ctx)))
    }

    fn slide(&mut self, photo: Photo, start: f64) -> Slide {
        let mut rng = rand::rng();
        let mut display =
            self.display * rng.random_range(1.0 - DISPLAY_JITTER..=1.0 + DISPLAY_JITTER);
        if self.shown == 0 {
            // Stagger monitors: with two screens the second one changes half a
            // period after the first, with three every third of a period…
            display *= 0.5 + self.phase;
        }
        self.shown += 1;
        let (zoom, pan_from, pan_to) = match self.config.motion {
            None => ((1.0, 1.0), (0.0, 0.0), (0.0, 0.0)),
            Some(motion) => {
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
                (zoom, from, to)
            }
        };
        Slide {
            photo,
            start,
            display,
            zoom,
            pan_from,
            pan_to,
        }
    }

    /// Where `slide` is drawn at `now`.
    fn rect(&self, slide: &Slide, now: f64) -> Rect {
        let viewport = self.viewport.rect();
        let (w, h) = (slide.photo.width(), slide.photo.height());
        match self.config.motion {
            None => fit_rect(w, h, viewport, self.config.fit),
            Some(motion) => {
                // The motion spans the fade in, the display and the fade out.
                let duration = slide.display + 2.0 * self.fade;
                let t = motion.easing.apply(progress(now, slide.start, duration));
                let f = |a: f32, b: f32| lerp(f64::from(a), f64::from(b), t) as f32;
                pan_zoom_rect(
                    w,
                    h,
                    viewport,
                    f(slide.zoom.0, slide.zoom.1),
                    f(slide.pan_from.0, slide.pan_to.0),
                    f(slide.pan_from.1, slide.pan_to.1),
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
        PhotoSpec {
            fit: self.config.fit,
            scale: 1.0,
        }
    }

    fn photos_needed(&self, _now: f64) -> usize {
        usize::from(self.queued.is_none())
    }

    fn on_photo(&mut self, photo: Photo, _now: f64) -> Result<()> {
        // Extra photos (e.g. after a fallback) are dropped.
        if self.queued.is_none() {
            self.queued = Some(photo);
        }
        Ok(())
    }

    fn advance(&mut self, now: f64, scene: &mut Scene) -> Result<()> {
        // The first photo fades in from black; the next ones cross-fade once
        // the current one has been shown long enough.
        let due = match &self.current {
            None => true,
            Some(current) => {
                self.previous.is_none() && now >= current.start + self.fade + current.display
            }
        };
        if due {
            if let Some(photo) = self.queued.take() {
                let next = self.slide(photo, now);
                self.previous = self.current.replace(next);
            }
        }
        if let (Some(_), Some(current)) = (&self.previous, &self.current) {
            if now >= current.start + self.fade {
                self.previous = None;
            }
        }

        scene.clear();
        scene.background = gdk::RGBA::BLACK;
        if let Some(previous) = &self.previous {
            let rect = self.rect(previous, now);
            scene.push_item(SceneItem::texture(&previous.photo.texture, rect));
        }
        if let Some(current) = &self.current {
            let t = self
                .config
                .fade_easing
                .apply(progress(now, current.start, self.fade)) as f32;
            // Inside the group, the black fill hides the outgoing photo where
            // the incoming one is letterboxed: a true cross-fade.
            let fill = self.previous.as_ref().map(|_| scene.background);
            let rect = self.rect(current, now);
            scene
                .push_layer(t, fill)
                .push(SceneItem::texture(&current.photo.texture, rect));
        }
        Ok(())
    }

    fn resize(&mut self, viewport: Viewport) -> Result<()> {
        self.viewport = viewport;
        Ok(())
    }
}
