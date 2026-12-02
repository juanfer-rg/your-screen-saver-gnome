//! Floating: photos in white frames with soft shadows drift up across the
//! screen at different depths, gently swaying, all leaning with a breeze
//! that slowly turns (so they cross diagonally, one way and then the
//! other). Near cards are larger, brighter and faster; far ones are small,
//! dim and slow, which gives a gentle parallax.

use anyhow::Result;
use gtk::gdk;
use rand::RngExt;

use super::common::{fade_in, jitter, size_by_long_side, spread_point, FramedPhoto, PhotoQueue};
use super::{Fit, Photo, PhotoSpec, Scene, Shadow, Style, StyleContext, Viewport};
use crate::saver::easing::{lerp, progress};
use crate::saver::geometry::Rect;

pub const ID: &str = "floating";

/// Cards on screen at once, on average.
const CARDS: usize = 9;
/// Seconds a card takes from the bottom edge to the top one (medium speed),
/// for the nearest and the farthest depth.
const CROSSING_NEAR: f64 = 20.0;
const CROSSING_FAR: f64 = 34.0;
/// Longest side of a card, as a fraction of the screen height.
const SIZE_NEAR: f32 = 0.50;
const SIZE_FAR: f32 = 0.24;
/// White border, as a fraction of the card's longest side.
const BORDER: f32 = 0.035;
/// How visible the farthest cards are (the rest is background-coloured fog).
const OPACITY_FAR: f32 = 0.55;
/// Cards that appear in the middle of the screen fade in over this long.
const FADE_IN: f64 = 1.2;
/// Photos kept ready for the next cards.
const QUEUE: usize = 2;
/// Sideways drift of the breeze over a whole crossing (fraction of the
/// width) and seconds for it to turn back and forth.
const WIND: f32 = 0.3;
const WIND_PERIOD: f64 = 140.0;
/// Sway: amplitude (fraction of the width), tilt (degrees) and seconds per
/// swing (medium speed).
const SWAY: f32 = 0.012;
const SWAY_TILT: f32 = 3.0;
const SWAY_PERIOD: (f64, f64) = (6.0, 10.0);
/// Safety cap.
const MAX_CARDS: usize = CARDS * 2;

const BACKGROUND: gdk::RGBA = gdk::RGBA::new(0.04, 0.05, 0.07, 1.0);
const FRAME: gdk::RGBA = gdk::RGBA::new(0.97, 0.97, 0.96, 1.0);

#[derive(Debug)]
struct Card {
    photo: Photo,
    /// 0 = far, 1 = near.
    depth: f32,
    /// Horizontal centre at the bottom, as a fraction of the width.
    x: f32,
    /// Horizontal drift over the whole crossing (fraction of the width).
    drift: f32,
    tilt: (f32, f32),
    /// Gentle sway: seconds per swing and where in the swing it starts.
    sway_period: f64,
    sway_phase: f64,
    /// When the card was (or would have been) at the bottom edge.
    start: f64,
    duration: f64,
    /// When it appeared (for the fade-in of the first cards).
    born: f64,
}

impl Card {
    fn progress(&self, now: f64) -> f64 {
        progress(now, self.start, self.duration)
    }

    fn is_gone(&self, now: f64) -> bool {
        now >= self.start + self.duration
    }
}

pub struct Floating {
    viewport: Viewport,
    speed: f64,
    phase: f64,
    cards: Vec<Card>,
    queue: PhotoQueue,
    /// Progress values for the first cards, so the screen starts full
    /// instead of waiting for cards to rise from the bottom.
    prefill: Vec<f64>,
    next_spawn: f64,
    /// Depth of the next card (golden-ratio sequence: well spread).
    next_depth: f32,
}

pub fn new(ctx: &StyleContext) -> Result<Box<dyn Style>> {
    Ok(Box::new(Floating::new(ctx)))
}

impl Floating {
    fn new(ctx: &StyleContext) -> Self {
        let mut prefill: Vec<f64> = (0..CARDS)
            .map(|i| 0.12 + 0.74 * i as f64 / (CARDS - 1) as f64)
            .collect();
        // Shuffle so depths and heights are not correlated.
        let mut rng = rand::rng();
        for i in (1..prefill.len()).rev() {
            prefill.swap(i, rng.random_range(0..=i));
        }
        Self {
            viewport: ctx.viewport,
            speed: ctx.speed,
            phase: ctx.phase,
            cards: Vec::with_capacity(MAX_CARDS),
            queue: PhotoQueue::new(QUEUE),
            prefill,
            next_spawn: 0.0,
            next_depth: rng.random_range(0.0..1.0),
        }
    }

    fn crossing(&self, depth: f32) -> f64 {
        lerp(CROSSING_FAR, CROSSING_NEAR, f64::from(depth)) / self.speed
    }

    /// Seconds between two cards so that about [`CARDS`] are on screen.
    fn interval(&self) -> f64 {
        (CROSSING_NEAR + CROSSING_FAR) / 2.0 / self.speed / CARDS as f64
    }

    fn spawn(&mut self, photo: Photo, now: f64) {
        let mut rng = rand::rng();
        let depth = self.next_depth;
        self.next_depth = (self.next_depth + 0.618_034) % 1.0;
        let duration = self.crossing(depth);
        let start_progress = self.prefill.pop().unwrap_or(0.0);
        // Stay away from the cards that are at a similar height now.
        let recent: Vec<(f32, f32)> = self
            .cards
            .iter()
            .filter(|c| (c.progress(now) - start_progress).abs() < 0.25)
            .map(|c| (c.x, 0.0))
            .collect();
        // A slowly turning breeze: cards cross diagonally, all leaning the
        // same way, and the way changes every minute or so.
        let breeze = WIND * (std::f64::consts::TAU * now / WIND_PERIOD).sin() as f32;
        let drift = breeze + jitter(&mut rng, 0.08);
        let (x, _) = spread_point(&mut rng, 6, &recent, |r| (r.random_range(0.1..0.9), 0.0));
        // Keep the whole path on screen.
        let x = x.clamp(0.08 - drift.min(0.0), 0.92 - drift.max(0.0));
        self.cards.push(Card {
            photo,
            depth,
            x,
            drift,
            tilt: (jitter(&mut rng, 6.0), jitter(&mut rng, 6.0)),
            sway_period: rng.random_range(SWAY_PERIOD.0..SWAY_PERIOD.1) / self.speed,
            sway_phase: rng.random_range(0.0..1.0),
            start: now - start_progress * duration,
            duration,
            born: now,
        });
        // Far cards are drawn first.
        self.cards.sort_by(|a, b| a.depth.total_cmp(&b.depth));
        let interval = self.interval() * rng.random_range(0.75..1.25);
        self.next_spawn = now
            + if self.prefill.is_empty() && start_progress > 0.0 {
                // The last prefilled card: let the first rising one follow
                // at this monitor's own moment.
                interval * (0.5 + self.phase)
            } else if self.prefill.is_empty() {
                interval
            } else {
                0.0
            };
    }

    fn draw(&self, card: &Card, now: f64, scene: &mut Scene) {
        let vp = self.viewport;
        let long = vp.height
            * lerp(
                f64::from(SIZE_FAR),
                f64::from(SIZE_NEAR),
                f64::from(card.depth),
            ) as f32;
        let (w, h) = size_by_long_side(card.photo.width() / card.photo.height(), long);
        let border = long * BORDER;
        let (fw, fh) = (w + 2.0 * border, h + 2.0 * border);
        let t = card.progress(now) as f32;
        // From just below the bottom edge to just above the top one.
        let cy = (vp.height + fh / 2.0) - t * (vp.height + fh);
        let swing =
            (std::f64::consts::TAU * (now / card.sway_period + card.sway_phase)).sin() as f32;
        let cx = (card.x + card.drift * t + SWAY * swing) * vp.width;
        let frame = Rect::new(cx - fw / 2.0, cy - fh / 2.0, fw, fh);
        if frame.bottom() < 0.0 || frame.y > vp.height {
            return;
        }
        let window = Rect::new(frame.x + border, frame.y + border, w, h);
        let d = card.depth;
        // Far cards melt into the background.
        let fog = (1.0 - d) * (1.0 - OPACITY_FAR);
        let framed = FramedPhoto {
            photo: &card.photo,
            frame,
            window,
            frame_color: FRAME,
            rotation: card.tilt.0 + (card.tilt.1 - card.tilt.0) * t + SWAY_TILT * swing,
            scale: 1.0,
            offset: (0.0, 0.0),
            shadow: Some(Shadow::soft(8.0 + 22.0 * d, 3.0 + 10.0 * d, 0.55)),
            tint: None,
            fog: Some(gdk::RGBA::new(
                BACKGROUND.red(),
                BACKGROUND.green(),
                BACKGROUND.blue(),
                fog,
            )),
        };
        framed.draw(scene, fade_in(now, card.born, FADE_IN));
    }
}

impl Style for Floating {
    fn id(&self) -> &'static str {
        ID
    }

    fn photo_spec(&self) -> PhotoSpec {
        // The nearest cards are about half the screen tall.
        PhotoSpec {
            fit: Fit::Contain,
            scale: SIZE_NEAR + 0.05,
        }
    }

    fn photos_needed(&self, _now: f64) -> usize {
        if self.cards.len() >= MAX_CARDS {
            0
        } else {
            self.queue.missing()
        }
    }

    fn on_photo(&mut self, photo: Photo, _now: f64) -> Result<()> {
        self.queue.push(photo);
        Ok(())
    }

    fn advance(&mut self, now: f64, scene: &mut Scene) -> Result<()> {
        self.cards.retain(|card| !card.is_gone(now));
        while now >= self.next_spawn && self.cards.len() < MAX_CARDS {
            let on_screen = |p: &Photo| self.cards.iter().any(|c| c.photo.path == p.path);
            let Some(photo) = self.queue.pop_unlike(on_screen) else {
                break;
            };
            self.spawn(photo, now);
        }
        scene.clear();
        scene.background = BACKGROUND;
        for card in &self.cards {
            self.draw(card, now, scene);
        }
        Ok(())
    }

    fn resize(&mut self, viewport: Viewport) -> Result<()> {
        self.viewport = viewport;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::common::sim::Sim;
    use super::*;

    #[test]
    fn screen_fills_and_memory_is_bounded() {
        let mut sim = Sim::new(ID, Viewport::default(), 1.0);
        sim.run(5.0, 1.0 / 30.0);
        // The first cards are spread over the screen right away.
        assert!(
            sim.scene.layers.len() >= CARDS - 2,
            "{}",
            sim.scene.layers.len()
        );
        sim.run(300.0, 1.0 / 10.0);
        assert_eq!(sim.empty_frames, 0);
        assert!(sim.max_alive <= MAX_CARDS + QUEUE, "{}", sim.max_alive);
        // Cards keep coming (and old ones are released).
        assert!(sim.delivered > 60, "{}", sim.delivered);
        assert!(sim.alive() <= MAX_CARDS + QUEUE);
    }

    #[test]
    fn faster_speed_means_more_cards_per_minute() {
        let mut slow = Sim::new(ID, Viewport::default(), 0.6);
        let mut fast = Sim::new(ID, Viewport::default(), 1.6);
        slow.run(120.0, 0.1);
        fast.run(120.0, 0.1);
        assert!(
            fast.delivered > slow.delivered * 2,
            "{} vs {}",
            fast.delivered,
            slow.delivered
        );
    }

    #[test]
    fn depth_sets_size_and_speed() {
        let style = Floating::new(&StyleContext::new(Viewport::default(), 1.0));
        assert!(style.crossing(1.0) < style.crossing(0.0));
        assert!((style.interval() - 3.0).abs() < 1e-9);
    }
}
