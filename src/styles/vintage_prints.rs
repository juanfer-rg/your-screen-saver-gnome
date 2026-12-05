//! Vintage Prints: instant-camera prints with a white frame (wider at the
//! bottom) drop one by one onto a pile on a dark table, each at a random
//! angle. When the pile grows past [`PILE`] prints, the oldest one fades
//! away and its texture is freed.

use std::collections::VecDeque;

use anyhow::Result;
use gtk::gdk;
use rand::RngExt;

use super::common::{jitter, spread_point, FramedPhoto, PhotoQueue};
use super::{Easing, Fit, Photo, PhotoSpec, Scene, Shadow, Style, StyleContext, Viewport};
use crate::saver::easing::{lerp, progress};
use crate::saver::geometry::Rect;

pub const ID: &str = "vintage_prints";

/// Prints on the table at most (the oldest one then leaves).
const PILE: usize = 12;
/// Seconds between drops (medium speed); the first few come faster so the
/// table is not empty for long.
const INTERVAL: f64 = 4.0;
const FIRST_INTERVAL: f64 = 1.0;
const FIRST_PRINTS: usize = 4;
/// Seconds of a drop and of the oldest print fading away.
const DROP: f64 = 1.2;
const LEAVE: f64 = 1.2;
/// Print width, as a fraction of the screen height.
const WIDTH: f32 = 0.34;
/// Where print centres may land, as fractions of the screen: the whole
/// table, prints near the edges hang over it a little.
const AREA_X: (f32, f32) = (0.1, 0.9);
const AREA_Y: (f32, f32) = (0.14, 0.86);
/// Random candidates per drop; the one farthest from the prints already on
/// the table wins, so the pile spreads over the table instead of the centre.
const TRIES: usize = 16;
/// Frame, as fractions of the print width.
const BORDER: f32 = 0.055;
const BOTTOM: f32 = 0.2;
/// The photo window's aspect is the photo's, clamped to this range.
const WINDOW_ASPECT: (f32, f32) = (0.8, 1.25);
/// Most rotation of a print on the table, degrees.
const MAX_ROTATION: f32 = 14.0;
/// A dropping print starts this much larger (closer to the viewer).
const DROP_SCALE: f32 = 1.55;
const QUEUE: usize = 2;

/// Pure black, so OLED screens stay off where there are no photos.
const BACKGROUND: gdk::RGBA = gdk::RGBA::BLACK;
const PAPER: gdk::RGBA = gdk::RGBA::new(0.96, 0.95, 0.91, 1.0);
/// A warm, faded tint over the photos.
const TINT: gdk::RGBA = gdk::RGBA::new(0.95, 0.78, 0.52, 0.13);

#[derive(Debug)]
struct Print {
    photo: Photo,
    /// Centre, as fractions of the screen.
    center: (f32, f32),
    rotation: f32,
    /// Extra rotation while falling.
    spin: f32,
    /// Width jitter factor.
    size: f32,
    start: f64,
    /// When it started to fade away.
    leaving: Option<f64>,
}

/// Frame and photo window of a print `width` wide (logical pixels) for a
/// photo with `aspect`, centred on `center`.
fn print_rects(aspect: f32, width: f32, center: (f32, f32)) -> (Rect, Rect) {
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect.clamp(WINDOW_ASPECT.0, WINDOW_ASPECT.1)
    } else {
        1.0
    };
    let border = width * BORDER;
    let window_w = width - 2.0 * border;
    let window_h = window_w / aspect;
    let height = border + window_h + width * BOTTOM;
    let frame = Rect::new(
        center.0 - width / 2.0,
        center.1 - height / 2.0,
        width,
        height,
    );
    let window = Rect::new(frame.x + border, frame.y + border, window_w, window_h);
    (frame, window)
}

pub struct VintagePrints {
    viewport: Viewport,
    speed: f64,
    prints: VecDeque<Print>,
    queue: PhotoQueue,
    next_drop: f64,
    dropped: usize,
}

pub fn new(ctx: &StyleContext) -> Result<Box<dyn Style>> {
    Ok(Box::new(VintagePrints::new(ctx)))
}

impl VintagePrints {
    fn new(ctx: &StyleContext) -> Self {
        Self {
            viewport: ctx.viewport,
            speed: ctx.speed,
            prints: VecDeque::with_capacity(PILE + 2),
            queue: PhotoQueue::new(QUEUE),
            next_drop: FIRST_INTERVAL / ctx.speed * ctx.phase,
            dropped: 0,
        }
    }

    fn update(&mut self, now: f64) {
        let leave = LEAVE / self.speed;
        self.prints
            .retain(|p| p.leaving.is_none_or(|start| now < start + leave));
        if now < self.next_drop {
            return;
        }
        let on_screen = |p: &Photo| self.prints.iter().any(|q| q.photo.path == p.path);
        let Some(photo) = self.queue.pop_unlike(on_screen) else {
            return;
        };
        let mut rng = rand::rng();
        let aspect = self.viewport.width / self.viewport.height.max(1.0);
        let on_table: Vec<(f32, f32)> = self
            .prints
            .iter()
            .filter(|p| p.leaving.is_none())
            .map(|p| (p.center.0, p.center.1 / aspect))
            .collect();
        // Spread in screen proportions, so distances are fair on both axes.
        let center = spread_point(&mut rng, TRIES, &on_table, |r| {
            (
                r.random_range(AREA_X.0..AREA_X.1),
                r.random_range(AREA_Y.0..AREA_Y.1) / aspect,
            )
        });
        self.prints.push_back(Print {
            photo,
            center: (center.0, center.1 * aspect),
            rotation: jitter(&mut rng, MAX_ROTATION),
            spin: jitter(&mut rng, 12.0),
            size: rng.random_range(0.92..1.08),
            start: now,
            leaving: None,
        });
        self.dropped += 1;
        // The oldest print still on the pile leaves once a new one lands.
        let staying = self.prints.iter().filter(|p| p.leaving.is_none()).count();
        if staying > PILE {
            if let Some(oldest) = self.prints.iter_mut().find(|p| p.leaving.is_none()) {
                oldest.leaving = Some(now + DROP / self.speed);
            }
        }
        let interval = if self.dropped < FIRST_PRINTS {
            FIRST_INTERVAL
        } else {
            INTERVAL * rng.random_range(0.8..1.2)
        };
        self.next_drop = now + interval / self.speed;
    }

    fn draw(&self, now: f64, scene: &mut Scene) {
        let vp = self.viewport;
        let drop = DROP / self.speed;
        let leave = LEAVE / self.speed;
        for print in &self.prints {
            let t = progress(now, print.start, drop);
            let e = Easing::OutCubic.apply(t) as f32;
            let landed =
                |from: f32, to: f32| lerp(f64::from(from), f64::from(to), f64::from(e)) as f32;
            let mut opacity =
                Easing::InOutSine.apply(progress(now, print.start, drop * 0.35)) as f32;
            if let Some(start) = print.leaving {
                opacity *= 1.0 - Easing::InOutSine.apply(progress(now, start, leave)) as f32;
            }
            let width = vp.height * WIDTH * print.size;
            let center = (print.center.0 * vp.width, print.center.1 * vp.height);
            let (frame, window) =
                print_rects(print.photo.width() / print.photo.height(), width, center);
            let framed = FramedPhoto {
                photo: &print.photo,
                frame,
                window,
                frame_color: PAPER,
                rotation: print.rotation + print.spin * (1.0 - e),
                scale: landed(DROP_SCALE, 1.0),
                // Falls in slightly from above.
                offset: (0.0, landed(-0.06 * vp.height, 0.0)),
                // High above the table the shadow is wide and faint.
                shadow: Some(Shadow::soft(
                    landed(40.0, 10.0),
                    landed(28.0, 4.0),
                    landed(0.25, 0.5),
                )),
                tint: Some(TINT),
                fog: None,
            };
            framed.draw(scene, opacity);
        }
    }
}

impl Style for VintagePrints {
    fn id(&self) -> &'static str {
        ID
    }

    fn photo_spec(&self) -> PhotoSpec {
        // About as large as a print (a portrait window is ~0.45 screen
        // heights tall).
        PhotoSpec {
            fit: Fit::Contain,
            scale: 0.5,
        }
    }

    fn photos_needed(&self, _now: f64) -> usize {
        self.queue.missing()
    }

    fn on_photo(&mut self, photo: Photo, _now: f64) -> Result<()> {
        self.queue.push(photo);
        Ok(())
    }

    fn advance(&mut self, now: f64, scene: &mut Scene) -> Result<()> {
        self.update(now);
        scene.clear();
        scene.background = BACKGROUND;
        self.draw(now, scene);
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
    fn frame_is_wider_at_the_bottom() {
        let (frame, window) = print_rects(1.0, 100.0, (50.0, 50.0));
        assert!(frame.contains_rect(&window));
        let top = window.y - frame.y;
        let bottom = frame.bottom() - window.bottom();
        assert!((top - 5.5).abs() < 1e-4);
        assert!((bottom - 20.0).abs() < 1e-4);
        assert_eq!(frame.center(), (50.0, 50.0));
        // Panoramas get a clamped window, not a sliver.
        let (_, window) = print_rects(3.0, 100.0, (0.0, 0.0));
        assert!((window.width / window.height - WINDOW_ASPECT.1).abs() < 1e-4);
    }

    #[test]
    fn pile_is_recycled() {
        let mut sim = Sim::new(ID, Viewport::default(), 1.6);
        sim.run(400.0, 1.0 / 20.0);
        assert_eq!(sim.empty_frames, 0);
        assert!(sim.delivered > PILE * 5, "{}", sim.delivered);
        // The pile, one print leaving, one landing and the queue.
        assert!(sim.max_alive <= PILE + 2 + QUEUE, "{}", sim.max_alive);
    }

    #[test]
    fn first_prints_come_quickly() {
        let mut sim = Sim::new(ID, Viewport::default(), 1.0);
        sim.run(4.0, 1.0 / 30.0);
        // 3 items per print (frame, photo, tint).
        assert!(
            sim.scene.item_count() >= 3 * 3,
            "{}",
            sim.scene.item_count()
        );
    }

    #[test]
    fn prints_spread_over_the_table() {
        let vp = Viewport::default();
        let mut sim = Sim::new(ID, vp, 1.0);
        sim.run(60.0, 1.0 / 20.0);
        // The frame is the first item of each print's layer; its centre is
        // the print's centre (the transform turns around it).
        let centers: Vec<(f32, f32)> = sim
            .scene
            .layers
            .iter()
            .filter_map(|layer| layer.items.first())
            .map(|frame| frame.rect.center())
            .collect();
        assert!(centers.len() >= 8, "{}", centers.len());
        let span = |f: fn(&(f32, f32)) -> f32| {
            let values = centers.iter().map(f);
            let min = values.clone().fold(f32::INFINITY, f32::min);
            let max = values.fold(f32::NEG_INFINITY, f32::max);
            max - min
        };
        assert!(span(|c| c.0) > 0.5 * vp.width, "{centers:?}");
        assert!(span(|c| c.1) > 0.45 * vp.height, "{centers:?}");
        // Not bunched in the middle: on average far from the centre.
        let (cx, cy) = vp.rect().center();
        let mean = centers
            .iter()
            .map(|c| ((c.0 - cx) / vp.width).hypot((c.1 - cy) / vp.height))
            .sum::<f32>()
            / centers.len() as f32;
        assert!(mean > 0.2, "{mean}");
    }
}
