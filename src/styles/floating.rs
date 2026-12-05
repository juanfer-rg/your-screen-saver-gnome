//! Floating: photos with rounded corners and soft shadows drift across the
//! screen at different depths, gently swaying. They all ride one current
//! that now and then turns smoothly to another heading (up, down, left or
//! right, never the same twice in a row), with a breeze that pushes them
//! slightly sideways so they cross diagonally. Near cards are larger,
//! faster and sharp; far ones are small, slow, blurred and veiled by fog,
//! which gives a gentle parallax.

use std::f64::consts::{FRAC_PI_2, PI, TAU};

use anyhow::Result;
use gtk::gdk;
use rand::{Rng, RngExt};

use super::common::{fade_in, jitter, size_by_long_side, spread_point, PhotoQueue};
use super::{Fit, Photo, PhotoSpec, Scene, SceneItem, Shadow, Style, StyleContext, Viewport};
use crate::saver::easing::{lerp, progress, Easing};
use crate::saver::geometry::Rect;
use crate::saver::scene::transform_around;

pub const ID: &str = "floating";

/// Cards in play at once (on screen, or entering or leaving it: about 9
/// are in view).
const CARDS: usize = 13;
/// Seconds a card takes to cross the screen's height, for the nearest and
/// the farthest depth (sideways crossings take longer, at the same speed).
const CROSSING_NEAR: f64 = 20.0;
const CROSSING_FAR: f64 = 34.0;
/// Longest side of a card, as a fraction of the screen height.
const SIZE_NEAR: f32 = 0.50;
const SIZE_FAR: f32 = 0.24;
/// Corner radius, as a fraction of the card's longest side.
const CORNER: f32 = 0.035;
/// How visible the farthest cards are (the rest is background-coloured fog).
const OPACITY_FAR: f32 = 0.55;
/// Blur of the farthest cards (fraction of the screen height); cards nearer
/// than `FOCUS` (depth) are sharp.
const BLUR_FAR: f32 = 0.0035;
const FOCUS: f32 = 0.5;
/// The first cards, placed on screen right away, fade in over this long.
const FADE_IN: f64 = 1.2;
/// Photos kept ready for the next cards.
const QUEUE: usize = 2;
/// How long the current keeps a heading (seconds, at medium speed) and how
/// long it takes to turn to the next one.
const HOLD: (f64, f64) = (60.0, 100.0);
const TURN: f64 = 12.0;
/// Sideways breeze, as a fraction of the forward speed, and seconds for it
/// to swing from one side to the other and back.
const BREEZE: f32 = 0.3;
const BREEZE_PERIOD: f64 = 140.0;
/// Sway: amplitude (fraction of the width), tilt (degrees) and seconds per
/// swing (medium speed).
const SWAY: f32 = 0.012;
const SWAY_TILT: f32 = 3.0;
const SWAY_PERIOD: (f64, f64) = (6.0, 10.0);
/// A card that left the screen (or never made it in after a turn) is
/// dropped after this many seconds outside.
const OUTSIDE: f64 = 3.0;
/// Safety cap.
const MAX_CARDS: usize = CARDS * 2;

/// Pure black, so OLED screens stay off where there are no photos.
const BACKGROUND: gdk::RGBA = gdk::RGBA::BLACK;

/// Where the current carries the cards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Heading {
    Up,
    Down,
    Left,
    Right,
}

impl Heading {
    const ALL: [Self; 4] = [Self::Up, Self::Down, Self::Left, Self::Right];

    /// Direction of motion in screen coordinates (y grows downwards).
    fn angle(self) -> f64 {
        match self {
            Self::Right => 0.0,
            Self::Down => FRAC_PI_2,
            Self::Left => PI,
            Self::Up => -FRAC_PI_2,
        }
    }

    /// Any heading but this one.
    fn other<R: Rng + ?Sized>(self, rng: &mut R) -> Self {
        let others: Vec<Self> = Self::ALL.into_iter().filter(|h| *h != self).collect();
        others[rng.random_range(0..others.len())]
    }
}

/// The current every card rides: a heading held for a while, then a smooth
/// turn to another one.
#[derive(Debug)]
struct Flow {
    heading: Heading,
    /// Angles (radians) at the start and end of the last turn.
    from: f64,
    to: f64,
    turn_start: f64,
    next_turn: f64,
    speed: f64,
}

impl Flow {
    fn new<R: Rng + ?Sized>(rng: &mut R, speed: f64, phase: f64) -> Self {
        let heading = Heading::ALL[rng.random_range(0..Heading::ALL.len())];
        let angle = heading.angle();
        Self {
            heading,
            from: angle,
            to: angle,
            turn_start: f64::NEG_INFINITY,
            // Monitors turn at different moments.
            next_turn: lerp(HOLD.0, HOLD.1, phase) / speed,
            speed,
        }
    }

    /// Direction of motion now (radians).
    fn angle(&self, now: f64) -> f64 {
        let t = Easing::InOutSine.apply(progress(now, self.turn_start, TURN / self.speed));
        lerp(self.from, self.to, t)
    }

    /// Starts the next turn when it is time.
    fn update<R: Rng + ?Sized>(&mut self, rng: &mut R, now: f64) {
        if now < self.next_turn {
            return;
        }
        let next = self.heading.other(rng);
        let from = self.angle(now).rem_euclid(TAU);
        // The shortest way round (either way for a U-turn).
        let mut delta = (next.angle() - from).rem_euclid(TAU);
        if delta > PI + 1e-6 || ((delta - PI).abs() < 1e-6 && rng.random_bool(0.5)) {
            delta -= TAU;
        }
        self.heading = next;
        self.from = from;
        self.to = from + delta;
        self.turn_start = now;
        self.next_turn = now + (TURN + rng.random_range(HOLD.0..HOLD.1)) / self.speed;
    }
}

#[derive(Debug)]
struct Card {
    photo: Photo,
    /// 0 = far, 1 = near.
    depth: f32,
    /// Centre, as fractions of the viewport (survives a resize).
    x: f32,
    y: f32,
    /// This card's own lean, added to the breeze (fraction of its speed).
    cross: f32,
    tilt: f32,
    /// Gentle sway: seconds per swing and where in the swing it starts.
    sway_period: f64,
    sway_phase: f64,
    /// When it appeared (for the fade-in of the first cards).
    born: f64,
    /// Since when it has been completely off screen.
    outside_since: Option<f64>,
}

pub struct Floating {
    viewport: Viewport,
    speed: f64,
    phase: f64,
    cards: Vec<Card>,
    queue: PhotoQueue,
    flow: Flow,
    /// Cards still to be placed on screen right away, so it starts full
    /// instead of waiting for cards to drift in.
    prefill: usize,
    next_spawn: f64,
    last_frame: Option<f64>,
    /// Depth of the next card (golden-ratio sequence: well spread).
    next_depth: f32,
}

pub fn new(ctx: &StyleContext) -> Result<Box<dyn Style>> {
    Ok(Box::new(Floating::new(ctx)))
}

impl Floating {
    fn new(ctx: &StyleContext) -> Self {
        let mut rng = rand::rng();
        Self {
            viewport: ctx.viewport,
            speed: ctx.speed,
            phase: ctx.phase,
            cards: Vec::with_capacity(MAX_CARDS),
            queue: PhotoQueue::new(QUEUE),
            flow: Flow::new(&mut rng, ctx.speed, ctx.phase),
            prefill: CARDS,
            next_spawn: 0.0,
            last_frame: None,
            next_depth: rng.random_range(0.0..1.0),
        }
    }

    fn crossing(&self, depth: f32) -> f64 {
        lerp(CROSSING_FAR, CROSSING_NEAR, f64::from(depth)) / self.speed
    }

    /// Shortest wait between two cards drifting in.
    fn min_gap(&self) -> f64 {
        (CROSSING_NEAR + CROSSING_FAR) / 2.0 / self.speed / CARDS as f64 * 0.4
    }

    /// Longest side of a card at `depth`, in logical pixels.
    fn long_side(&self, depth: f32) -> f32 {
        self.viewport.height
            * lerp(f64::from(SIZE_FAR), f64::from(SIZE_NEAR), f64::from(depth)) as f32
    }

    /// Half the diagonal of a card: it is off screen once its centre is
    /// this far beyond an edge, whatever its tilt.
    fn reach(&self, card: &Card) -> f32 {
        let (w, h) = size_by_long_side(
            card.photo.width() / card.photo.height(),
            self.long_side(card.depth),
        );
        (w * w + h * h).sqrt() / 2.0
    }

    /// Velocity (logical pixels per second) of a card now.
    fn velocity(&self, card: &Card, now: f64) -> (f32, f32) {
        let angle = self.flow.angle(now);
        let (sin, cos) = (angle.sin() as f32, angle.cos() as f32);
        let breeze = BREEZE * (TAU * now / (BREEZE_PERIOD / self.speed)).sin() as f32;
        let side = breeze + card.cross;
        let speed = (f64::from(self.viewport.height) / self.crossing(card.depth)) as f32;
        (speed * (cos - sin * side), speed * (sin + cos * side))
    }

    fn spawn(&mut self, photo: Photo, now: f64) {
        let mut rng = rand::rng();
        let depth = self.next_depth;
        self.next_depth = (self.next_depth + 0.618_034) % 1.0;
        let vp = self.viewport;
        let (w, h) = size_by_long_side(photo.width() / photo.height(), self.long_side(depth));
        let reach = (w * w + h * h).sqrt() / 2.0;
        let prefilled = self.prefill > 0;
        let angle = self.flow.angle(now);
        let forward = (angle.cos() as f32, angle.sin() as f32);
        // Points in units of the screen height, so distances are fair.
        let recent: Vec<(f32, f32)> = self
            .cards
            .iter()
            .map(|c| (c.x * vp.width / vp.height, c.y))
            .collect();
        let sample = |r: &mut rand::rngs::ThreadRng| {
            let point = (
                r.random_range(0.1..0.9) * vp.width,
                r.random_range(0.1..0.9) * vp.height,
            );
            let (x, y) = if prefilled {
                point
            } else {
                entry_point(point, forward, reach, vp)
            };
            (x / vp.height, y / vp.height)
        };
        let (x, y) = spread_point(&mut rng, 8, &recent, sample);
        self.cards.push(Card {
            photo,
            depth,
            x: x * vp.height / vp.width,
            y,
            cross: jitter(&mut rng, 0.1),
            tilt: jitter(&mut rng, 5.0),
            sway_period: rng.random_range(SWAY_PERIOD.0..SWAY_PERIOD.1) / self.speed,
            sway_phase: rng.random_range(0.0..1.0),
            born: if prefilled { now } else { now - FADE_IN },
            outside_since: None,
        });
        // Far cards are drawn first.
        self.cards.sort_by(|a, b| a.depth.total_cmp(&b.depth));
        if prefilled {
            self.prefill -= 1;
            if self.prefill == 0 {
                // The first card drifting in comes at this monitor's moment.
                self.next_spawn = now + self.min_gap() * (1.0 + 2.0 * self.phase);
            }
        } else {
            self.next_spawn = now + self.min_gap() * rng.random_range(1.0..1.6);
        }
    }

    /// Moves every card by the time since the last frame and drops the
    /// ones that are gone.
    fn step(&mut self, now: f64) {
        let dt = self
            .last_frame
            .map_or(0.0, |last| (now - last).clamp(0.0, 0.25)) as f32;
        self.last_frame = Some(now);
        let vp = self.viewport;
        let moves: Vec<((f32, f32), f32)> = self
            .cards
            .iter()
            .map(|c| (self.velocity(c, now), self.reach(c)))
            .collect();
        for (card, (v, reach)) in self.cards.iter_mut().zip(moves) {
            card.x += v.0 * dt / vp.width;
            card.y += v.1 * dt / vp.height;
            let (px, py) = (card.x * vp.width, card.y * vp.height);
            let outside =
                px < -reach || px > vp.width + reach || py < -reach || py > vp.height + reach;
            card.outside_since = if outside {
                card.outside_since.or(Some(now))
            } else {
                None
            };
        }
        let keep: Vec<bool> = self
            .cards
            .iter()
            .map(|card| {
                let Some(since) = card.outside_since else {
                    return true;
                };
                // Heading away from the screen, or lingering outside.
                let (px, py) = (card.x * vp.width, card.y * vp.height);
                let v = self.velocity(card, now);
                let to_centre = (vp.width / 2.0 - px, vp.height / 2.0 - py);
                let away = v.0 * to_centre.0 + v.1 * to_centre.1 < 0.0;
                !away && now - since < OUTSIDE / self.speed
            })
            .collect();
        let mut keep = keep.into_iter();
        self.cards.retain(|_| keep.next().unwrap_or(true));
    }

    fn draw(&self, card: &Card, now: f64, scene: &mut Scene) {
        let vp = self.viewport;
        let long = self.long_side(card.depth);
        let (w, h) = size_by_long_side(card.photo.width() / card.photo.height(), long);
        let swing = (TAU * (now / card.sway_period + card.sway_phase)).sin() as f32;
        // The sway goes across the current.
        let angle = self.flow.angle(now);
        let sway = SWAY * vp.width * swing;
        let cx = card.x * vp.width - angle.sin() as f32 * sway;
        let cy = card.y * vp.height + angle.cos() as f32 * sway;
        let rect = Rect::new(cx - w / 2.0, cy - h / 2.0, w, h);
        let reach = self.reach(card);
        if cx < -reach || cx > vp.width + reach || cy < -reach || cy > vp.height + reach {
            return;
        }
        let d = card.depth;
        let transform = transform_around(cx, cy, |t| t.rotate(card.tilt + SWAY_TILT * swing));
        let radius = long * CORNER;
        let layer = scene.push_layer(fade_in(now, card.born, FADE_IN), None);
        layer.set_blur(blur(d) * vp.height);
        layer.push(
            SceneItem::texture(&card.photo.texture, rect)
                .transform(transform.clone())
                .corner_radius(radius)
                .shadow(Shadow::soft(8.0 + 22.0 * d, 3.0 + 10.0 * d, 0.55))
                .filter(gtk::gsk::ScalingFilter::Trilinear),
        );
        // Far cards melt into the background.
        let fog = (1.0 - d) * (1.0 - OPACITY_FAR);
        if fog > 0.0 {
            let color =
                gdk::RGBA::new(BACKGROUND.red(), BACKGROUND.green(), BACKGROUND.blue(), fog);
            layer.push(
                SceneItem::color(color, rect)
                    .transform(transform)
                    .corner_radius(radius),
            );
        }
    }
}

/// Blur of a card at `depth`, as a fraction of the screen height.
fn blur(depth: f32) -> f32 {
    BLUR_FAR * ((FOCUS - depth) / FOCUS).max(0.0)
}

/// Moves `point` back against `forward` (a unit vector) until a card
/// `reach` pixels around it just touches the edge of the viewport, so it
/// drifts in from there.
fn entry_point(point: (f32, f32), forward: (f32, f32), reach: f32, vp: Viewport) -> (f32, f32) {
    let back = |p: f32, dir: f32, size: f32| {
        if dir > 1e-4 {
            // Moving towards +: back to the low edge.
            (p + reach) / dir
        } else if dir < -1e-4 {
            (size + reach - p) / -dir
        } else {
            f32::INFINITY
        }
    };
    let s = back(point.0, forward.0, vp.width).min(back(point.1, forward.1, vp.height));
    // A pixel short of the edge: it is on its way in, not outside.
    let s = (s - 1.0).max(0.0);
    (point.0 - forward.0 * s, point.1 - forward.1 * s)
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
        self.flow.update(&mut rand::rng(), now);
        self.step(now);
        while now >= self.next_spawn && self.cards.len() < CARDS {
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
    use rand::SeedableRng;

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
        // Long enough for several turns of the current.
        sim.run(600.0, 1.0 / 10.0);
        assert_eq!(sim.empty_frames, 0);
        assert!(sim.max_alive <= MAX_CARDS + QUEUE, "{}", sim.max_alive);
        // Cards keep coming (and old ones are released).
        assert!(sim.delivered > 100, "{}", sim.delivered);
        assert!(sim.alive() <= MAX_CARDS + QUEUE);
    }

    #[test]
    fn faster_speed_means_more_cards_per_minute() {
        let mut slow = Sim::new(ID, Viewport::default(), 0.6);
        let mut fast = Sim::new(ID, Viewport::default(), 1.6);
        slow.run(300.0, 0.1);
        fast.run(300.0, 0.1);
        // Not quite the speed ratio (2.7): sideways crossings are longer
        // and the headings are random.
        assert!(
            fast.delivered * 2 > slow.delivered * 3,
            "{} vs {}",
            fast.delivered,
            slow.delivered
        );
    }

    #[test]
    fn depth_sets_size_speed_and_blur() {
        let style = Floating::new(&StyleContext::new(Viewport::default(), 1.0));
        assert!(style.crossing(1.0) < style.crossing(0.0));
        assert!(style.long_side(1.0) > style.long_side(0.0));
        assert!((blur(0.0) - BLUR_FAR).abs() < 1e-6);
        assert!(blur(0.3) > 0.0 && blur(0.3) < blur(0.0));
        assert_eq!(blur(FOCUS), 0.0);
        assert_eq!(blur(1.0), 0.0);
    }

    #[test]
    fn current_turns_smoothly_and_never_repeats() {
        let mut rng = rand::rngs::StdRng::seed_from_u64(3);
        let mut flow = Flow::new(&mut rng, 1.0, 0.5);
        let mut headings = vec![flow.heading];
        let mut last = flow.angle(0.0);
        let mut now = 0.0;
        while now < 3_000.0 {
            flow.update(&mut rng, now);
            if *headings.last().unwrap() != flow.heading {
                headings.push(flow.heading);
            }
            // No jumps, and never more than a half turn at a time.
            let angle = flow.angle(now);
            let jump = (angle - last).rem_euclid(TAU);
            assert!(jump.min(TAU - jump) < 0.05, "{now}: {last} -> {angle}");
            assert!((flow.to - flow.from).abs() <= PI + 1e-9);
            last = angle;
            now += 0.1;
        }
        assert!(headings.len() > 20, "{}", headings.len());
        assert!(headings.windows(2).all(|w| w[0] != w[1]));
        for heading in Heading::ALL {
            assert!(headings.contains(&heading), "{heading:?} never came");
        }
        // Once a turn is over, it heads exactly where it says.
        flow.update(&mut rng, now);
        let settled = flow.angle(now + TURN);
        let error = (settled - flow.heading.angle()).rem_euclid(TAU);
        assert!(error.min(TAU - error) < 1e-9);
    }

    #[test]
    fn cards_enter_from_the_upstream_edge() {
        let vp = Viewport::new(1600.0, 900.0, 1.0);
        let reach = 100.0;
        let p = (800.0, 450.0);
        // Rising: they come from below the bottom edge.
        let (x, y) = entry_point(p, (0.0, -1.0), reach, vp);
        assert!((x - 800.0).abs() < 1e-3);
        assert!((y - (900.0 + reach - 1.0)).abs() < 1e-3, "{y}");
        // Going left: from the right edge.
        let (x, _) = entry_point(p, (-1.0, 0.0), reach, vp);
        assert!((x - (1600.0 + reach - 1.0)).abs() < 1e-3, "{x}");
        // Diagonal: from whichever edge it reaches first going back.
        let d = std::f32::consts::FRAC_1_SQRT_2;
        let (x, y) = entry_point(p, (d, d), reach, vp);
        assert!((y + reach).abs() < 1.0, "{x}, {y}");
        assert!(x > -reach);
    }
}
