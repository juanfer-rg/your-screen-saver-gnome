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

use super::{FadeMask, Fit, Photo, PhotoSpec, Scene, SceneItem, Style, StyleContext, Viewport};
use crate::saver::easing::{lerp, progress, Easing};
use crate::saver::geometry::{
    fit_rect, inset_tile, mosaic_candidates, pan_zoom_rect, panel_gap, panel_layout, Mosaic,
    MosaicKind, Rect,
};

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
    pub effects: Effects,
}

/// Which movements the photos make.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effects {
    /// Zoom in or out (at random) while panning across.
    ZoomAndPan,
    /// Each photo picks one [`Effect`] at random.
    Varied,
}

/// One photo's movement with [`Effects::Varied`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    ZoomIn,
    ZoomOut,
    /// Zoomed in, sliding sideways.
    PanHorizontal,
    /// Zoomed in, sliding up or down.
    PanVertical,
    /// Zooming in while travelling from one corner towards the other.
    Diagonal,
}

impl Effect {
    pub const ALL: [Self; 5] = [
        Self::ZoomIn,
        Self::ZoomOut,
        Self::PanHorizontal,
        Self::PanVertical,
        Self::Diagonal,
    ];
}

/// The screen edge a new slide comes in from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

impl Side {
    pub const ALL: [Self; 4] = [Self::Left, Self::Right, Self::Top, Self::Bottom];

    /// Unit vector pointing from the screen centre to this edge.
    fn vector(self) -> (f32, f32) {
        match self {
            Self::Left => (-1.0, 0.0),
            Self::Right => (1.0, 0.0),
            Self::Top => (0.0, -1.0),
            Self::Bottom => (0.0, 1.0),
        }
    }
}

/// How one slide replaces the previous one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transition {
    /// Cross-fade.
    Fade,
    /// The new slide comes in from a side behind a soft, feathered edge,
    /// sliding in a little, while the old one drifts the other way (like
    /// the Windows 11 Photos slideshow).
    Wipe(Side),
    /// The new slide slides in from a side and pushes the old one out.
    Push(Side),
}

/// Which transitions a slideshow uses.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Transitions {
    /// Always a cross-fade.
    Fade,
    /// A soft wipe with probability `wipe`, a push with probability `push`,
    /// otherwise a cross-fade; sides are random and the same transition
    /// never comes twice in a row.
    Mixed { wipe: f64, push: f64 },
}

impl Transitions {
    /// The transition after `previous` (`None` for the first slide, which
    /// always fades in from black).
    fn pick(self, previous: Option<Transition>, rng: &mut impl rand::Rng) -> Transition {
        let (Self::Mixed { wipe, push }, Some(previous)) = (self, previous) else {
            return Transition::Fade;
        };
        for _ in 0..8 {
            let roll: f64 = rng.random_range(0.0..1.0);
            let side = Side::ALL[rng.random_range(0..Side::ALL.len())];
            let next = if roll < wipe {
                Transition::Wipe(side)
            } else if roll < wipe + push {
                Transition::Push(side)
            } else {
                Transition::Fade
            };
            if next != previous {
                return next;
            }
        }
        if previous == Transition::Fade {
            Transition::Wipe(Side::Right)
        } else {
            Transition::Fade
        }
    }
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
    pub transitions: Transitions,
    /// Seconds of a wipe or push (medium speed); `fade` is used for
    /// cross-fades.
    pub wipe: f64,
    /// With [`Layout::Panels`], chance (`0..=1`) that a slide is a collage
    /// ([`mosaic_layout`]) even when one photo would fill the screen.
    pub mosaic: f64,
    /// If set, every transition lasts a random time in this range (seconds
    /// at medium speed) instead of `fade` / `wipe`.
    pub transition_range: Option<(f64, f64)>,
}

/// A collage is used only if it crops the photos less than this on average.
const MOSAIC_MAX_CROP: f32 = 0.35;

/// Width of the feathered edge of a wipe, as a fraction of the screen size
/// along the wipe.
const WIPE_FEATHER: f32 = 0.3;
/// How far the incoming / outgoing slide moves during a wipe (fraction of
/// the screen size along the wipe).
const WIPE_SLIDE_IN: f32 = 0.08;
const WIPE_SLIDE_OUT: f32 = 0.04;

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
        match motion.effects {
            Effects::ZoomAndPan => Self::zoom_and_pan(motion, rng.random_bool(0.5)),
            Effects::Varied => {
                Self::effect(motion, Effect::ALL[rng.random_range(0..Effect::ALL.len())])
            }
        }
    }

    /// Zoom in (or out) while panning from one side to roughly the other.
    fn zoom_and_pan(motion: &Motion, zoom_in: bool) -> Self {
        let mut rng = rand::rng();
        let zoom = if zoom_in {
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

    fn effect(motion: &Motion, effect: Effect) -> Self {
        let mut rng = rand::rng();
        let mut sign = || if rng.random_bool(0.5) { 1.0f32 } else { -1.0 };
        let held = (motion.zoom_max, motion.zoom_max);
        match effect {
            Effect::ZoomIn => Self::zoom_and_pan(motion, true),
            Effect::ZoomOut => Self::zoom_and_pan(motion, false),
            // Pans use all the slack the zoom (and the crop) leave.
            Effect::PanHorizontal => {
                let s = sign();
                Self {
                    zoom: held,
                    pan_from: (-s, 0.0),
                    pan_to: (s, 0.0),
                }
            }
            Effect::PanVertical => {
                let s = sign();
                Self {
                    zoom: held,
                    pan_from: (0.0, -s),
                    pan_to: (0.0, s),
                }
            }
            Effect::Diagonal => {
                let (sx, sy) = (sign(), sign());
                Self {
                    zoom: (
                        motion.zoom_min + (motion.zoom_max - motion.zoom_min) * 0.4,
                        motion.zoom_max,
                    ),
                    pan_from: (-sx, -sy),
                    pan_to: (sx, sy),
                }
            }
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
    transition: Transition,
    /// Seconds the transition into this slide lasts.
    transition_time: f64,
}

/// The slideshow style. See the module docs.
pub struct Slideshow {
    config: SlideshowConfig,
    viewport: Viewport,
    display: f64,
    fade: f64,
    wipe: f64,
    speed: f64,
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
    /// Template of the last collage, not used again for the next one.
    last_mosaic: Option<MosaicKind>,
}

impl Slideshow {
    pub fn new(config: SlideshowConfig, ctx: &StyleContext) -> Self {
        Self {
            config,
            viewport: ctx.viewport,
            display: config.display / ctx.speed,
            fade: config.fade / ctx.speed,
            wipe: config.wipe / ctx.speed,
            speed: ctx.speed,
            current: None,
            previous: None,
            queued: VecDeque::new(),
            first_arrival: None,
            phase: ctx.phase,
            shown: 0,
            last_mosaic: None,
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
        let collage =
            self.config.mosaic > 0.0 && rand::rng().random_bool(self.config.mosaic.clamp(0.0, 1.0));
        if let Some(mosaic) = collage
            .then(|| {
                pick_mosaic(
                    mosaic_candidates(&aspects, viewport, MOSAIC_MAX_CROP),
                    max,
                    self.last_mosaic,
                )
            })
            .flatten()
        {
            self.last_mosaic = Some(mosaic.kind);
            log::debug!(
                "{}: collage {:?}, {:.0}% cropped",
                self.config.id,
                mosaic.kind,
                mosaic.crop * 100.0
            );
            return self.tiles_from(&mosaic.photos, &mosaic.rects);
        }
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
        self.tiles_from(&panel.photos, &panel.rects)
    }

    /// Takes the queued photos `photos` (indices) and puts them in `rects`
    /// (viewport coordinates).
    fn tiles_from(&mut self, photos: &[usize], rects: &[Rect]) -> Vec<Tile> {
        let viewport = self.viewport.rect();
        // Remove from the back so the earlier indices stay valid.
        let mut order: Vec<usize> = photos.to_vec();
        order.sort_unstable_by(|a, b| b.cmp(a));
        order.dedup();
        let mut taken: Vec<(usize, Photo)> = order
            .into_iter()
            .filter_map(|i| self.queued.remove(i).map(|p| (i, p)))
            .collect();
        let mut tiles = Vec::with_capacity(photos.len());
        for (&index, rect) in photos.iter().zip(rects).rev() {
            let Some(k) = taken.iter().position(|(i, _)| *i == index) else {
                continue;
            };
            let (_, photo) = taken.swap_remove(k);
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
        let previous = self.current.as_ref().map(|s| s.transition);
        let transition = self.config.transitions.pick(previous, &mut rng);
        let transition_time = match (self.config.transition_range, transition) {
            (Some((min, max)), _) if max > min => rng.random_range(min..=max) / self.speed,
            (Some((min, _)), _) => min / self.speed,
            (None, Transition::Fade) => self.fade,
            (None, Transition::Wipe(_) | Transition::Push(_)) => self.wipe,
        };
        Slide {
            tiles,
            start,
            display,
            transition,
            transition_time,
        }
    }

    /// Seconds `slide` takes to come in.
    fn transition_time(&self, slide: &Slide) -> f64 {
        slide.transition_time
    }

    /// Longest a transition can last.
    fn longest_transition(&self) -> f64 {
        match self.config.transition_range {
            Some((min, max)) => min.max(max) / self.speed,
            None => self.fade.max(self.wipe),
        }
    }

    /// Pushes the items of `slide` at `now` into `layer`, moved by
    /// `offset` logical pixels and seen through `mask`.
    fn draw(
        &self,
        slide: &Slide,
        now: f64,
        layer: &mut crate::saver::scene::Layer,
        offset: (f32, f32),
        mask: Option<FadeMask>,
    ) {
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
            let mut rect = self.rect(slide, tile, tile_box, now);
            let mut tile_box = tile_box;
            for r in [&mut rect, &mut tile_box] {
                r.x += offset.0;
                r.y += offset.1;
            }
            let mut item = SceneItem::texture(&tile.photo.texture, rect);
            if slide.tiles.len() > 1 || offset != (0.0, 0.0) {
                item = item.clip(tile_box);
            }
            if let Some(mask) = mask {
                item = item.mask(mask);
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
                // The motion spans the transition in, the display and the
                // transition out.
                let duration = slide.transition_time + slide.display + self.longest_transition();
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
            Some(current) => Some(current.start + self.transition_time(current) + current.display),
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
            if now >= current.start + self.transition_time(current) {
                self.previous = None;
            }
        }

        scene.clear();
        scene.background = gdk::RGBA::BLACK;
        let Some(current) = &self.current else {
            return Ok(());
        };
        let duration = self.transition_time(current);
        let background = scene.background;
        let (width, height) = (self.viewport.width, self.viewport.height);
        // Moves `amount` screen sizes towards `side`.
        let shift = |side: Side, amount: f32| {
            let (x, y) = side.vector();
            (x * amount * width, y * amount * height)
        };
        match (&self.previous, current.transition) {
            (Some(previous), Transition::Wipe(side)) => {
                let e = Easing::InOutCubic.apply(progress(now, current.start, duration)) as f32;
                let mask = wipe_mask(side, e, width, height);
                let old = shift(side, -e * WIPE_SLIDE_OUT);
                self.draw(previous, now, scene.push_layer(1.0, None), old, None);
                let layer = scene.push_layer(1.0, None);
                // A masked background under the new slide hides the old one
                // in the gaps between panels.
                layer.push(SceneItem::color(background, self.viewport.rect()).mask(mask));
                let new = shift(side, (1.0 - e) * WIPE_SLIDE_IN);
                self.draw(current, now, layer, new, Some(mask));
            }
            (Some(previous), Transition::Push(side)) => {
                let e = Easing::InOutCubic.apply(progress(now, current.start, duration)) as f32;
                self.draw(
                    previous,
                    now,
                    scene.push_layer(1.0, None),
                    shift(side, -e),
                    None,
                );
                let layer = scene.push_layer(1.0, None);
                let new = shift(side, 1.0 - e);
                let mut cover = self.viewport.rect();
                cover.x += new.0;
                cover.y += new.1;
                layer.push(SceneItem::color(background, cover));
                self.draw(current, now, layer, new, None);
            }
            (previous, _) => {
                if let Some(previous) = previous {
                    self.draw(previous, now, scene.push_layer(1.0, None), (0.0, 0.0), None);
                }
                let t = self
                    .config
                    .fade_easing
                    .apply(progress(now, current.start, duration)) as f32;
                // Inside the group, the black fill hides the outgoing photo
                // where the incoming one is letterboxed: a true cross-fade.
                let fill = previous.as_ref().map(|_| background);
                self.draw(current, now, scene.push_layer(t, fill), (0.0, 0.0), None);
            }
        }
        Ok(())
    }

    fn resize(&mut self, viewport: Viewport) -> Result<()> {
        self.viewport = viewport;
        Ok(())
    }
}

/// Picks one of the collages `candidates` (with at most `max` photos) at
/// random, favouring the ones that crop less; the 2 × 2 grid counts half,
/// so collages of landscapes are not always grids. The template `avoid`
/// (the previous collage's) is skipped unless it is the only one that fits.
fn pick_mosaic(candidates: Vec<Mosaic>, max: usize, avoid: Option<MosaicKind>) -> Option<Mosaic> {
    let weight = |m: &Mosaic| {
        let base = if m.kind == MosaicKind::Grid { 0.5 } else { 1.0 };
        base * f64::from(1.0 - m.crop).max(0.05)
    };
    let mut candidates: Vec<Mosaic> = candidates
        .into_iter()
        .filter(|m| m.photos.len() <= max)
        .collect();
    if candidates.iter().any(|m| Some(m.kind) != avoid) {
        candidates.retain(|m| Some(m.kind) != avoid);
    }
    let total: f64 = candidates.iter().map(weight).sum();
    if total <= 0.0 {
        return None;
    }
    let mut roll = rand::rng().random_range(0.0..total);
    for m in &candidates {
        roll -= weight(m);
        if roll < 0.0 {
            return Some(m.clone());
        }
    }
    candidates.into_iter().last()
}

/// Alpha mask of a wipe from `side` at eased progress `e`: opaque on the
/// side the new slide comes from, transparent ahead of the feathered edge.
fn wipe_mask(side: Side, e: f32, width: f32, height: f32) -> FadeMask {
    let length = match side {
        Side::Left | Side::Right => width,
        Side::Top | Side::Bottom => height,
    };
    let feather = length * WIPE_FEATHER;
    // Distance the edge has travelled from the side it starts at; it ends
    // a feather past the opposite side.
    let travelled = e * (length + feather);
    let (edge, inner) = match side {
        Side::Right | Side::Bottom => (length - travelled, length - travelled + feather),
        Side::Left | Side::Top => (travelled, travelled - feather),
    };
    let point = |v: f32| match side {
        Side::Left | Side::Right => (v, 0.0),
        Side::Top | Side::Bottom => (0.0, v),
    };
    FadeMask {
        start: point(edge),
        end: point(inner),
        from: 0.0,
        to: 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::super::common::sim;
    use super::*;

    #[test]
    fn mixed_transitions_alternate_safely() {
        let config = super::super::windows_photos::CONFIG;
        let ctx = StyleContext::new(Viewport::default(), 1.6);
        let mut show = Slideshow::new(config, &ctx);
        let mut scene = Scene::new();
        let mut kinds = Vec::new();
        let mut next_photo = 0;
        let mut now = 0.0;
        while now < 600.0 {
            for _ in 0..show.photos_needed(now) {
                // Landscape photos only (one per slide).
                show.on_photo(sim::photo(next_photo * 6), now).unwrap();
                next_photo += 1;
            }
            show.advance(now, &mut scene).unwrap();
            let current = show.current.as_ref().map(|s| (s.start, s.transition));
            if let Some(current) = current {
                if kinds.last().is_none_or(|(start, _)| *start != current.0) {
                    kinds.push(current);
                }
            }
            if show.previous.is_some() {
                // While changing: the old slide plus the new one.
                assert!(scene.layers.len() >= 2);
            }
            now += 1.0 / 30.0;
        }
        let kinds: Vec<Transition> = kinds.into_iter().map(|(_, k)| k).collect();
        assert_eq!(kinds[0], Transition::Fade);
        assert!(kinds.windows(2).all(|w| w[0] != w[1]), "{kinds:?}");
        let count = |f: fn(&Transition) -> bool| kinds.iter().filter(|k| f(k)).count();
        let wipes = count(|k| matches!(k, Transition::Wipe(_)));
        let pushes = count(|k| matches!(k, Transition::Push(_)));
        let fades = count(|k| *k == Transition::Fade);
        assert!(
            wipes > 5 && pushes > 5 && fades > 5,
            "{wipes} {pushes} {fades}"
        );
        // Every side is used.
        for side in Side::ALL {
            assert!(kinds.contains(&Transition::Wipe(side)), "{side:?}");
        }
    }

    #[test]
    fn grids_are_a_minority() {
        let wide = 16.0 / 9.0;
        let vp = Rect::from_size(1920.0, 1080.0);
        let mut grids = 0;
        for _ in 0..400 {
            let candidates = mosaic_candidates(&[wide; 4], vp, MOSAIC_MAX_CROP);
            if pick_mosaic(candidates, 4, None).unwrap().kind == MosaicKind::Grid {
                grids += 1;
            }
        }
        assert!((20..120).contains(&grids), "{grids} of 400");
    }

    #[test]
    fn wipe_mask_sweeps_across() {
        let (w, h) = (1920.0, 1080.0);
        for side in Side::ALL {
            let alpha = |e: f32, p: (f32, f32)| {
                let m = wipe_mask(side, e, w, h);
                let axis = (m.end.0 - m.start.0, m.end.1 - m.start.1);
                let len2 = axis.0 * axis.0 + axis.1 * axis.1;
                let t = ((p.0 - m.start.0) * axis.0 + (p.1 - m.start.1) * axis.1) / len2;
                m.from + (m.to - m.from) * t.clamp(0.0, 1.0)
            };
            let points = [(0.0, 0.0), (w / 2.0, h / 2.0), (w, h), (w, 0.0), (0.0, h)];
            for p in points {
                assert_eq!(alpha(0.0, p), 0.0, "{side:?} {p:?}: old slide at the start");
                assert_eq!(alpha(1.0, p), 1.0, "{side:?} {p:?}: new slide at the end");
            }
            // Half-way, the new slide shows on the side it comes from.
            let (x, y) = side.vector();
            let near = (w / 2.0 + x * w * 0.45, h / 2.0 + y * h * 0.45);
            let far = (w / 2.0 - x * w * 0.45, h / 2.0 - y * h * 0.45);
            assert!(alpha(0.5, near) > 0.9 && alpha(0.5, far) < 0.1, "{side:?}");
        }
    }

    #[test]
    fn collages_are_frequent_with_landscapes() {
        let config = super::super::windows_photos::CONFIG;
        let mut show = Slideshow::new(config, &StyleContext::new(Viewport::default(), 1.0));
        let mut sizes = Vec::new();
        for round in 0..200 {
            for i in 0..show.photos_needed(0.0) {
                // 16:9 landscapes (each one alone fills the screen).
                show.on_photo(sim::photo((round * 4 + i) * 6 + 2), 0.0)
                    .unwrap();
            }
            sizes.push(show.take_tiles().len());
        }
        let collages = sizes.iter().filter(|&&n| n > 1).count();
        // About `config.mosaic` of the slides.
        assert!((60..140).contains(&collages), "{collages} of 200");
        assert!(sizes.iter().all(|&n| n == 1 || n >= 3), "{sizes:?}");
        // Not only grids: three-photo collages show up too.
        assert!(sizes.contains(&3), "{sizes:?}");
    }

    #[test]
    fn collages_never_repeat_their_template() {
        let wide = 16.0 / 9.0;
        let vp = Rect::from_size(1920.0, 1080.0);
        let mut last = None;
        let mut kinds = Vec::new();
        for _ in 0..300 {
            let candidates = mosaic_candidates(&[wide; 4], vp, MOSAIC_MAX_CROP);
            let kind = pick_mosaic(candidates, 4, last).unwrap().kind;
            assert_ne!(Some(kind), last);
            kinds.push(kind);
            last = Some(kind);
        }
        // Still varied: several templates show up.
        let mut distinct = kinds.clone();
        distinct.sort_by_key(|k| format!("{k:?}"));
        distinct.dedup();
        assert!(distinct.len() >= 3, "{distinct:?}");
        // When only the template to avoid fits, it is used anyway.
        let only: Vec<Mosaic> = mosaic_candidates(&[wide; 4], vp, MOSAIC_MAX_CROP)
            .into_iter()
            .filter(|m| m.kind == MosaicKind::Grid)
            .collect();
        let picked = pick_mosaic(only, 4, Some(MosaicKind::Grid)).unwrap();
        assert_eq!(picked.kind, MosaicKind::Grid);
    }

    #[test]
    fn classic_has_occasional_collages_and_long_fades() {
        let config = super::super::classic::CONFIG;
        assert!(config.motion.is_none());
        assert_eq!(config.transitions, Transitions::Fade);
        assert!(config.fade >= 1.8, "{}", config.fade);
        let mut show = Slideshow::new(config, &StyleContext::new(Viewport::default(), 1.0));
        let mut kinds = Vec::new();
        for round in 0..300 {
            for i in 0..show.photos_needed(0.0) {
                // 16:9 landscapes (each one alone fills the screen).
                show.on_photo(sim::photo((round * 4 + i) * 6 + 2), 0.0)
                    .unwrap();
            }
            if show.take_tiles().len() > 1 {
                kinds.push(show.last_mosaic.unwrap());
            }
        }
        // About one slide in five, never the same template twice in a row.
        assert!((35..95).contains(&kinds.len()), "{} of 300", kinds.len());
        assert!(kinds.windows(2).all(|w| w[0] != w[1]), "{kinds:?}");
        // Every slide changes with a plain cross-fade of `fade` seconds.
        let slide = show.slide(Vec::new(), 0.0);
        assert_eq!(slide.transition, Transition::Fade);
        assert_eq!(slide.transition_time, config.fade);
    }

    #[test]
    fn windows_photos_use_every_effect() {
        let motion = super::super::windows_photos::CONFIG.motion.unwrap();
        let drifts: Vec<Drift> = (0..300).map(|_| Drift::random(&motion)).collect();
        let zoom_in = drifts.iter().filter(|d| d.zoom.0 < d.zoom.1).count();
        let zoom_out = drifts.iter().filter(|d| d.zoom.0 > d.zoom.1).count();
        let pans = drifts.iter().filter(|d| d.zoom.0 == d.zoom.1).count();
        assert!(
            zoom_in > 50 && zoom_out > 30 && pans > 60,
            "{zoom_in} {zoom_out} {pans}"
        );
        for effect in Effect::ALL {
            let d = Drift::effect(&motion, effect);
            let travel = (d.pan_to.0 - d.pan_from.0).abs() + (d.pan_to.1 - d.pan_from.1).abs();
            match effect {
                Effect::PanHorizontal | Effect::PanVertical => assert_eq!(travel, 2.0),
                Effect::Diagonal => assert_eq!(travel, 4.0),
                Effect::ZoomIn | Effect::ZoomOut => assert!(travel <= 4.0 * motion.pan),
            }
        }
    }

    #[test]
    fn transition_times_are_random_in_range() {
        let config = super::super::windows_photos::CONFIG;
        let (min, max) = config.transition_range.unwrap();
        let mut show = Slideshow::new(config, &StyleContext::new(Viewport::default(), 1.0));
        let times: Vec<f64> = (0..200)
            .map(|_| show.slide(Vec::new(), 0.0).transition_time)
            .collect();
        assert!(times.iter().all(|t| (min..=max).contains(t)), "{times:?}");
        let short = times.iter().filter(|&&t| t < min + 1.0).count();
        let long = times.iter().filter(|&&t| t > max - 1.0).count();
        assert!(short > 20 && long > 20, "{short} {long}");
        // Faster speed, shorter transitions.
        let mut fast = Slideshow::new(config, &StyleContext::new(Viewport::default(), 2.0));
        assert!(fast.slide(Vec::new(), 0.0).transition_time <= max / 2.0);
    }
}
