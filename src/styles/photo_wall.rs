//! Photo Wall: an endless wall of small photos, straight, drifting
//! across the screen. Cells that leave the screen are forgotten (their
//! textures freed) and new ones get fresh photos before they come in.
//!
//! The wall lives in its own plane ("world" coordinates, logical pixels):
//! cell (`col`, `row`) sits at `col · pitch_x + row · stagger`, `row ·
//! pitch_y`. The world point `origin` is drawn at the centre of the screen,
//! rotated by [`ANGLE`] (none, see there); `origin` moves along a heading
//! that turns now and then. The zoom breathes slowly.
//!
//! Every so often one of two things happens, in turn:
//! - The camera stops on one photo: it zooms in until the photo fills most
//!   of the screen, straightens it, holds, and goes back. That photo is
//!   asked for at a large size beforehand and put in a cell that is still
//!   off screen, so it is sharp and no photo visibly changes.
//! - The wall crumbles: row by row, from the top, its bricks shake, fall
//!   and pile up as rubble at the bottom; then the wall comes back with new
//!   photos in a diagonal wave while the rubble fades away.

use std::collections::BTreeMap;
use std::f64::consts::{PI, TAU};

use anyhow::Result;
use gtk::{gdk, graphene, gsk};
use rand::RngExt;

use super::common::{fade_in, PhotoQueue};
use super::{
    Easing, Fit, Photo, PhotoSpec, Scene, SceneItem, Shadow, Style, StyleContext, Viewport,
};
use crate::saver::easing::{clamp01, progress};
use crate::saver::geometry::{fit_rect, Rect};

pub const ID: &str = "photo_wall";

/// Rows of photos on the screen height.
const ROWS: f32 = 3.4;
/// Width / height of a cell.
const CELL_ASPECT: f32 = 4.0 / 3.0;
/// Each row is shifted by this fraction of a cell (brick pattern).
const STAGGER: f32 = 0.38;
/// Tilt of the wall, degrees, and how much it swings around it (degrees,
/// over a period in seconds). None: GSK draws a rotated wall through an
/// offscreen image every frame, which cost about 60 % of the rendering
/// (GPU 34 → 14 %, render thread 50 → 19 % on an AMD Renoir without it).
const ANGLE: f32 = 0.0;
const BREATH_ANGLE: f32 = 0.0;
const BREATH_ANGLE_PERIOD: f64 = 47.0;
/// The wall zooms in and out by this fraction over a period in seconds.
const BREATH_ZOOM: f32 = 0.05;
const BREATH_ZOOM_PERIOD: f64 = 31.0;
/// First direction the wall moves to (world coordinates; the photos
/// travel the other way on screen).
const DIRECTION: (f64, f64) = (1.0, 0.45);
/// Seconds to travel one cell width (medium speed).
const SECONDS_PER_CELL: f64 = 9.0;
/// The heading is kept for a random time in this range (seconds), then
/// turns by a random angle in [`TURN_BY`] (degrees) over [`TURN`] seconds.
const HOLD: (f64, f64) = (40.0, 75.0);
const TURN: f64 = 9.0;
const TURN_BY: (f64, f64) = (60.0, 150.0);
/// Cells this far (in cells) outside the screen get their photo ahead of
/// time; cells farther than [`KEEP_MARGIN`] are dropped.
const LOAD_MARGIN: f32 = 0.6;
const KEEP_MARGIN: f32 = 1.2;
/// Spare photos kept for the cells that come next.
const SPARE: usize = 2;
const FADE_IN: f64 = 0.8;

/// Seconds between events (close-ups and collapses, in turn), and of
/// zooming in, holding and zooming out (medium speed).
const FOCUS_EVERY: f64 = 26.0;
const ZOOM_IN: f64 = 2.6;
const HOLD_CLOSE: f64 = 5.0;
const ZOOM_OUT: f64 = 2.6;
/// A close-up photo fills this much of the screen height.
const FOCUS_HEIGHT: f32 = 0.74;
/// Give up waiting for the large photo after this long (seconds).
const HERO_WAIT: f64 = 8.0;
/// Size of the large photo (fraction of the screen, cover-fitted).
const HERO_SCALE: f32 = 0.85;

/// Collapse: seconds between rows starting to fall, plus up to
/// [`ROW_JITTER`] per brick; each brick shakes for [`SHAKE`] seconds first.
const ROW_DELAY: f64 = 0.6;
const ROW_JITTER: f64 = 0.35;
const SHAKE: f64 = 0.45;
/// How hard a brick shakes: degrees, and brick heights.
const SHAKE_TILT: f32 = 3.5;
const SHAKE_MOVE: f32 = 0.02;
/// Sideways drift of a falling brick (brick widths) and its spin
/// (degrees) on top of its resting tilt.
const DRIFT: f32 = 0.7;
const SPIN: f32 = 200.0;
/// Gravity, in screen heights per second².
const GRAVITY: f32 = 3.0;
/// The first brick to land lies this far (in brick heights) below the
/// bottom edge, and each one raises the pile by [`PILE_STEP`] there.
const PILE_BASE: f32 = 0.1;
const PILE_STEP: f32 = 0.28;
/// Largest tilt of a brick lying in the rubble (degrees).
const REST_TILT: f32 = 45.0;
/// Small bounce on landing: height (brick heights) and seconds.
const BOUNCE: f32 = 0.08;
const BOUNCE_TIME: f64 = 0.3;
/// Seconds the rubble rests before the wall comes back.
const PILE_REST: f64 = 0.8;
/// Impact: the cracks run from the hit to the farthest brick in this long
/// (seconds); the bricks shake for [`IMPACT_SHAKE`] first, are thrown at
/// up to [`IMPACT_SPEED`] screen heights per second (the nearest ones fly
/// at the camera, growing by up to [`IMPACT_GROW`] per second) and fade
/// over their last [`FLY_FADE`] of [`FLY_TIME`] seconds.
const IMPACT_SPREAD: f64 = 0.9;
const IMPACT_SHAKE: f64 = 0.15;
const IMPACT_SPEED: f32 = 1.3;
const IMPACT_GROW: f32 = 1.8;
const FLY_TIME: f64 = 2.2;
const FLY_FADE: f64 = 0.8;
/// The new wall starts to appear this long after the last brick is thrown.
const IMPACT_REVEAL: f64 = 0.8;
/// The screen jolts on impact: amplitude (screen heights) and seconds.
const JOLT: f32 = 0.015;
const JOLT_TIME: f64 = 0.6;
/// Longest wait (seconds) for the photos of the new wall.
const REVEAL_WAIT: f64 = 3.0;
/// The rubble fades away and sinks (brick heights) over this long.
const DEBRIS_FADE: f64 = 1.6;
const DEBRIS_SINK: f32 = 0.35;
/// The new wall appears in a diagonal wave lasting this long; each cell
/// fades in over [`CELL_FADE`].
const WAVE: f64 = 2.4;
const CELL_FADE: f64 = 0.9;

/// Pure black, so OLED screens stay off where there are no photos.
const BACKGROUND: gdk::RGBA = gdk::RGBA::BLACK;
/// Black like the background: an empty cell shows nothing (OLED screens).
const PLACEHOLDER: gdk::RGBA = gdk::RGBA::BLACK;

type Key = (i32, i32);

/// Sizes of the wall for a viewport.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Grid {
    cell_w: f32,
    cell_h: f32,
    pitch_x: f32,
    pitch_y: f32,
    stagger: f32,
}

impl Grid {
    fn new(viewport: &Viewport) -> Self {
        let gap = (viewport.height * 0.007).max(4.0);
        let cell_h = (viewport.height - gap * ROWS) / ROWS;
        let cell_w = cell_h * CELL_ASPECT;
        Self {
            cell_w,
            cell_h,
            pitch_x: cell_w + gap,
            pitch_y: cell_h + gap,
            stagger: (cell_w + gap) * STAGGER,
        }
    }

    /// Top-left corner of a cell in world coordinates.
    fn position(&self, (col, row): Key) -> (f64, f64) {
        (
            f64::from(col) * f64::from(self.pitch_x) + f64::from(row) * f64::from(self.stagger),
            f64::from(row) * f64::from(self.pitch_y),
        )
    }

    /// Every cell that overlaps the world box centred on `center` with
    /// half-sizes `half`.
    fn cells_in(&self, center: (f64, f64), half: (f64, f64)) -> Vec<Key> {
        let (px, py) = (f64::from(self.pitch_x), f64::from(self.pitch_y));
        let (x0, x1) = (center.0 - half.0, center.0 + half.0);
        let (y0, y1) = (center.1 - half.1, center.1 + half.1);
        let rows = ((y0 - f64::from(self.cell_h)) / py).ceil() as i32..=(y1 / py).floor() as i32;
        let mut keys = Vec::new();
        for row in rows {
            let shift = f64::from(row) * f64::from(self.stagger);
            let first = ((x0 - shift - f64::from(self.cell_w)) / px).ceil() as i32;
            let last = ((x1 - shift) / px).floor() as i32;
            keys.extend((first..=last).map(|col| (col, row)));
        }
        keys.sort_unstable();
        keys
    }
}

/// Half-size of the screen's bounding box in world coordinates (the screen
/// rotated by `angle` degrees), plus `margin` on every side.
fn world_half_extent(viewport: &Viewport, angle: f32, margin: (f32, f32)) -> (f64, f64) {
    let (s, c) = f64::from(angle.to_radians()).sin_cos();
    let (w, h) = (f64::from(viewport.width), f64::from(viewport.height));
    (
        (w * c.abs() + h * s.abs()) / 2.0 + f64::from(margin.0),
        (w * s.abs() + h * c.abs()) / 2.0 + f64::from(margin.1),
    )
}

/// How the wall is drawn: the world point `target` (relative to the
/// origin) at the centre of the screen, rotated by `angle` degrees and
/// scaled by `scale`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct View {
    angle: f32,
    scale: f32,
    target: (f32, f32),
}

impl View {
    fn transform(&self, center: (f32, f32)) -> gsk::Transform {
        let transform = gsk::Transform::new().translate(&graphene::Point::new(center.0, center.1));
        // No rotation at all when straight, so the transform stays a plain
        // scale + translation (GSK's fast path).
        let transform = if self.angle == 0.0 {
            transform
        } else {
            transform.rotate(self.angle)
        };
        transform
            .scale(self.scale, self.scale)
            .translate(&graphene::Point::new(-self.target.0, -self.target.1))
    }

    /// Screen position of world point `p` (relative to the origin).
    fn screen_point(&self, center: (f32, f32), p: (f64, f64)) -> (f32, f32) {
        let (s, c) = f64::from(self.angle.to_radians()).sin_cos();
        let k = f64::from(self.scale);
        let x = (p.0 - f64::from(self.target.0)) * k;
        let y = (p.1 - f64::from(self.target.1)) * k;
        (
            center.0 + (x * c - y * s) as f32,
            center.1 + (x * s + y * c) as f32,
        )
    }
}

/// What the wall is doing besides drifting.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Focus {
    /// Next event at this time.
    Idle { next: f64 },
    /// Asked for a large photo at this time.
    Waiting { since: f64 },
    /// The large photo is in cell `key`, which reaches the centre around
    /// `at` (wall time, see `PhotoWall::travel`).
    Armed { key: Key, at: f64 },
    /// Zooming on `key` since `start`.
    Close { key: Key, start: f64 },
    /// The bricks are falling (see `PhotoWall::debris`); the new wall
    /// starts to appear at `reveal`.
    /// The new wall waits for its photos until `latest` at most.
    Collapse { reveal: f64, latest: f64 },
}

#[derive(Debug, Default)]
struct Cell {
    photo: Option<Photo>,
    shown: f64,
}

/// Thrown by an impact: initial velocity (pixels per second), spin
/// (degrees per second) and growth (per second, flying at the camera), at
/// normal speed.
#[derive(Debug, Clone, Copy)]
struct Throw {
    vel: (f32, f32),
    spin: f32,
    grow: f32,
    gravity: f32,
}

/// A photo falling off the wall, in screen coordinates.
struct Brick {
    photo: Photo,
    /// Centre on the wall.
    from: (f32, f32),
    size: (f32, f32),
    /// Degrees on the wall and lying in the rubble.
    angle: f32,
    rest: f32,
    /// When it starts shaking, falling (or flying) and lands (or is gone).
    shake: f64,
    fall: f64,
    land: f64,
    /// How far it falls and drifts sideways (pixels).
    drop: f32,
    drift: f32,
    /// Whether it sinks behind the rubble (it was already below its top).
    behind: bool,
    throw: Option<Throw>,
}

/// Where a brick is: centre, degrees, scale and opacity.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Pose {
    x: f32,
    y: f32,
    angle: f32,
    scale: f32,
    alpha: f32,
}

impl Brick {
    fn pose(&self, now: f64, speed: f64) -> Pose {
        let (x, y) = self.from;
        let pose = |x, y, angle| Pose {
            x,
            y,
            angle,
            scale: 1.0,
            alpha: 1.0,
        };
        if now < self.fall {
            let shaking = progress(now, self.shake, (self.fall - self.shake).max(1e-3)) as f32;
            let wobble = (now * 53.0).sin() as f32 * shaking;
            let jolt = (now * 37.0).cos() as f32 * shaking;
            return pose(
                x + wobble * SHAKE_MOVE * self.size.1,
                y + jolt * SHAKE_MOVE * self.size.1,
                self.angle + wobble * SHAKE_TILT,
            );
        }
        if let Some(throw) = self.throw {
            let t = ((now - self.fall) * speed) as f32;
            let gone = progress(now, self.land - FLY_FADE / speed, FLY_FADE / speed) as f32;
            let scale = 1.0 + throw.grow * t;
            return Pose {
                x: x + throw.vel.0 * t,
                y: y + throw.vel.1 * t + throw.gravity * t * t / 2.0,
                angle: self.angle + throw.spin * t,
                scale,
                // Bricks that fly at the camera fade before they fill it.
                alpha: (1.0 - gone) * (1.0 - ((scale - 2.2) / 1.2).clamp(0.0, 1.0)),
            };
        }
        if now < self.land {
            let u = ((now - self.fall) / (self.land - self.fall)) as f32;
            let turn = Easing::InQuad.apply(f64::from(u)) as f32;
            return pose(
                x + self.drift * u,
                y + self.drop * u * u,
                self.angle + (self.rest - self.angle) * turn,
            );
        }
        let bounce = progress(now, self.land, BOUNCE_TIME / speed);
        let lift = (PI * bounce).sin() as f32 * BOUNCE * self.size.1;
        pose(x + self.drift, y + self.drop - lift, self.rest)
    }
}

pub struct PhotoWall {
    viewport: Viewport,
    grid: Grid,
    phase: f64,
    /// World units per second along `heading` (radians, world coordinates).
    pace: f64,
    heading: f64,
    /// (from, to, start) of the turn in progress.
    turn: Option<(f64, f64, f64)>,
    next_turn: f64,
    origin: (f64, f64),
    cells: BTreeMap<Key, Cell>,
    spare: PhotoQueue,
    speed: f64,
    /// Seconds the wall has moved (it stops during events).
    travel: f64,
    last_now: Option<f64>,
    focus: Focus,
    /// Whether the next event is a collapse (otherwise a close-up), and
    /// whether the next collapse is an impact (otherwise rows falling).
    collapse_next: bool,
    impact_next: bool,
    debris: Vec<Brick>,
    /// Point (screen) and time of the impact of the current collapse.
    impact: Option<((f32, f32), f64)>,
}

pub fn new(ctx: &StyleContext) -> Result<Box<dyn Style>> {
    Ok(Box::new(PhotoWall::new(ctx)))
}

impl PhotoWall {
    fn new(ctx: &StyleContext) -> Self {
        let grid = Grid::new(&ctx.viewport);
        let pace = f64::from(grid.pitch_x) / SECONDS_PER_CELL * ctx.speed;
        // Each monitor starts at another part of the wall.
        let origin = (ctx.phase * 7.3 * f64::from(grid.pitch_x), 0.0);
        let hold = HOLD.0 + (HOLD.1 - HOLD.0) * ctx.phase;
        let mut wall = Self {
            viewport: ctx.viewport,
            grid,
            phase: ctx.phase,
            pace,
            heading: DIRECTION.1.atan2(DIRECTION.0),
            turn: None,
            next_turn: hold / ctx.speed,
            origin,
            cells: BTreeMap::new(),
            spare: PhotoQueue::new(SPARE),
            speed: ctx.speed,
            travel: 0.0,
            last_now: None,
            focus: Focus::Idle {
                next: FOCUS_EVERY * (0.7 + 0.5 * ctx.phase) / ctx.speed,
            },
            collapse_next: true,
            impact_next: true,
            debris: Vec::new(),
            impact: None,
        };
        wall.update_cells();
        wall
    }

    fn velocity(&self) -> (f64, f64) {
        let (s, c) = self.heading.sin_cos();
        (c * self.pace, s * self.pace)
    }

    /// Turns the heading now and then, but not while a close-up is being
    /// prepared (it predicts where the wall goes).
    fn update_heading(&mut self, now: f64) {
        if let Some((from, to, start)) = self.turn {
            let t = progress(now, start, TURN / self.speed);
            self.heading = from + (to - from) * Easing::InOutSine.apply(t);
            if t >= 1.0 {
                self.turn = None;
                let hold = rand::rng().random_range(HOLD.0..HOLD.1);
                self.next_turn = now + hold / self.speed;
            }
            return;
        }
        let free = matches!(self.focus, Focus::Idle { .. } | Focus::Collapse { .. });
        if free && now >= self.next_turn {
            let mut rng = rand::rng();
            let by = rng.random_range(TURN_BY.0..TURN_BY.1).to_radians();
            let to = if rng.random_bool(0.5) { by } else { -by };
            let from = self.heading.rem_euclid(TAU);
            self.heading = from;
            self.turn = Some((from, from + to, now));
        }
    }

    /// The breathing tilt (degrees) and zoom at `now`.
    fn breath(&self, now: f64) -> (f32, f32) {
        let t = now * self.speed;
        let angle = (TAU * (t / BREATH_ANGLE_PERIOD + self.phase)).sin() as f32;
        let zoom = (TAU * (t / BREATH_ZOOM_PERIOD + 0.7 * self.phase + 0.25)).sin() as f32;
        (ANGLE + BREATH_ANGLE * angle, 1.0 + BREATH_ZOOM * zoom)
    }

    fn view(&self, now: f64) -> View {
        let (angle, zoom) = self.breath(now);
        match self.close_up(now) {
            Some((key, f)) => {
                let q = self.center_of(key);
                let full = FOCUS_HEIGHT * self.viewport.height / self.grid.cell_h;
                View {
                    angle: angle * (1.0 - f),
                    scale: zoom + (full - zoom) * f,
                    target: ((q.0 as f32) * f, (q.1 as f32) * f),
                }
            }
            None => View {
                angle,
                scale: zoom,
                target: (0.0, 0.0),
            },
        }
    }

    /// Half-size, in world units, of the most the screen can show at any
    /// tilt and zoom, plus `cells` cells on every side.
    fn reach(&self, cells: f32) -> (f64, f64) {
        let half = world_half_extent(&self.viewport, ANGLE.abs() + BREATH_ANGLE, (0.0, 0.0));
        let k = 1.0 / f64::from(1.0 - BREATH_ZOOM);
        let margin = (
            f64::from(self.grid.pitch_x * cells),
            f64::from(self.grid.pitch_y * cells),
        );
        (half.0 * k + margin.0, half.1 * k + margin.1)
    }

    /// Adds the cells about to come in and forgets the ones that left.
    fn update_cells(&mut self) {
        let keep: Vec<Key> = self.grid.cells_in(self.origin, self.reach(KEEP_MARGIN));
        self.cells.retain(|key, _| keep.binary_search(key).is_ok());
        for key in self.grid.cells_in(self.origin, self.reach(LOAD_MARGIN)) {
            self.cells.entry(key).or_default();
        }
    }

    /// The empty cell that will be (or is) closest to the screen centre.
    fn most_urgent_empty(&self) -> Option<Key> {
        self.cells
            .iter()
            .filter(|(_, cell)| cell.photo.is_none())
            .map(|(key, _)| {
                let (dx, dy) = self.center_of(*key);
                (*key, dx * dx + dy * dy)
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(key, _)| key)
    }

    /// Whether a cell that could be on screen still waits for its photo.
    fn visible_empty(&self) -> bool {
        self.cells
            .iter()
            .any(|(key, cell)| cell.photo.is_none() && self.is_visible(*key))
    }

    fn empty_cells(&self) -> usize {
        self.cells.values().filter(|c| c.photo.is_none()).count()
    }

    fn fill(&mut self, photo: Photo, now: f64) -> Option<Photo> {
        let Some(key) = self.most_urgent_empty() else {
            return Some(photo);
        };
        if let Some(cell) = self.cells.get_mut(&key) {
            cell.photo = Some(photo);
            cell.shown = now;
        }
        None
    }

    /// Centre of cell `key` relative to the origin (world coordinates).
    fn center_of(&self, key: Key) -> (f64, f64) {
        let (x, y) = self.grid.position(key);
        (
            x + f64::from(self.grid.cell_w) / 2.0 - self.origin.0,
            y + f64::from(self.grid.cell_h) / 2.0 - self.origin.1,
        )
    }

    /// Whether any part of cell `key` could be on screen (without a
    /// close-up).
    fn is_visible(&self, key: Key) -> bool {
        let visible = self.reach(0.0);
        let (x, y) = self.center_of(key);
        let (hw, hh) = (
            f64::from(self.grid.cell_w) / 2.0,
            f64::from(self.grid.cell_h) / 2.0,
        );
        x - hw < visible.0 && x + hw > -visible.0 && y - hh < visible.1 && y + hh > -visible.1
    }

    /// The off-screen cell ahead that will pass closest to the centre of
    /// the screen, and in how many seconds of travel. It is looked for in
    /// the whole band of cells kept around the screen (wider than the one
    /// loaded ahead of time), which always holds one near the course: a
    /// cell far off it would take the camera out of the wall.
    fn cell_for_close_up(&self) -> Option<(Key, f64)> {
        let v = self.velocity();
        let speed2 = v.0 * v.0 + v.1 * v.1;
        if speed2 <= 0.0 {
            return None;
        }
        let near = f64::from(self.grid.pitch_x.max(self.grid.pitch_y)) * 0.75;
        self.grid
            .cells_in(self.origin, self.reach(KEEP_MARGIN))
            .into_iter()
            .filter(|key| !self.is_visible(*key))
            .filter_map(|key| {
                let q = self.center_of(key);
                let tau = (q.0 * v.0 + q.1 * v.1) / speed2;
                let miss = (q.0 - v.0 * tau).hypot(q.1 - v.1 * tau);
                (tau > 0.0 && miss < near).then_some((key, tau, miss))
            })
            .min_by(|a, b| a.2.total_cmp(&b.2).then(a.1.total_cmp(&b.1)))
            .map(|(key, tau, _)| (key, tau))
    }

    fn is_hero(&self, photo: &Photo) -> bool {
        let (_, device_h) = self.viewport.device_size();
        photo.height() >= device_h as f32 * 0.5
    }

    /// Advances the events.
    fn update_focus(&mut self, now: f64) {
        let close = (ZOOM_IN + HOLD_CLOSE + ZOOM_OUT) / self.speed;
        let rebuild = (WAVE + CELL_FADE) / self.speed;
        let idle = |now: f64| Focus::Idle {
            next: now + FOCUS_EVERY / self.speed,
        };
        let focus = self.focus;
        self.focus = match focus {
            Focus::Idle { next } if now >= next && self.collapse_next => {
                self.collapse_next = false;
                self.start_collapse(now)
            }
            // A close-up needs a straight course.
            Focus::Idle { next } if now >= next && self.turn.is_none() => {
                self.collapse_next = true;
                Focus::Waiting { since: now }
            }
            Focus::Waiting { since } if now >= since + HERO_WAIT => idle(now),
            Focus::Armed { key, .. } if !self.cells.contains_key(&key) => idle(now),
            Focus::Armed { key, at } if self.travel >= at => Focus::Close { key, start: now },
            Focus::Close { start, .. } if now >= start + close => idle(now),
            // The new wall waits until its photos are there.
            Focus::Collapse { reveal, latest }
                if now >= reveal && reveal < latest && self.visible_empty() =>
            {
                Focus::Collapse {
                    reveal: now.min(latest),
                    latest,
                }
            }
            Focus::Collapse { reveal, .. } if now >= reveal + rebuild => {
                self.debris.clear();
                self.impact = None;
                idle(now)
            }
            other => other,
        };
    }

    /// Takes the photos on screen off the wall as falling bricks.
    fn start_collapse(&mut self, now: f64) -> Focus {
        let view = self.view(now);
        let center = self.viewport.rect().center();
        let (w, h) = (self.viewport.width, self.viewport.height);
        let size = (self.grid.cell_w * view.scale, self.grid.cell_h * view.scale);
        let radius = size.0.hypot(size.1) / 2.0;
        let (grid, origin) = (self.grid, self.origin);
        let mut taken = Vec::new();
        for (key, cell) in &mut self.cells {
            let (x, y) = grid.position(*key);
            let p = view.screen_point(
                center,
                (
                    x + f64::from(grid.cell_w) / 2.0 - origin.0,
                    y + f64::from(grid.cell_h) / 2.0 - origin.1,
                ),
            );
            let on_screen =
                p.0 + radius > 0.0 && p.0 - radius < w && p.1 + radius > 0.0 && p.1 - radius < h;
            if let Some(photo) = cell.photo.take_if(|_| on_screen) {
                taken.push((key.1, p, photo));
            }
        }
        let impact = self.impact_next;
        self.impact_next = !impact;
        let reveal = if impact {
            self.throw_bricks(now, taken, view.angle, size)
        } else {
            self.drop_bricks(now, taken, view.angle, size)
        };
        Focus::Collapse {
            reveal,
            latest: reveal + REVEAL_WAIT / self.speed,
        }
    }

    /// Rows fall from the top and pile up at the bottom. Returns when the
    /// new wall may appear.
    fn drop_bricks(
        &mut self,
        now: f64,
        taken: Vec<(i32, (f32, f32), Photo)>,
        angle: f32,
        size: (f32, f32),
    ) -> f64 {
        let (w, h) = (self.viewport.width, self.viewport.height);
        let top = taken.iter().map(|t| t.0).min().unwrap_or(0);
        let speed = self.speed;
        let mut rng = rand::rng();
        let mut bricks: Vec<Brick> = taken
            .into_iter()
            .map(|(row, from, photo)| {
                let delay = f64::from(row - top) * ROW_DELAY + rng.random_range(0.0..ROW_JITTER);
                let shake = now + delay / speed;
                let spin = rng.random_range(-SPIN..SPIN);
                Brick {
                    photo,
                    from,
                    size,
                    angle,
                    rest: rng.random_range(-REST_TILT..REST_TILT) + spin,
                    shake,
                    fall: shake + SHAKE / speed,
                    land: 0.0,
                    drop: 0.0,
                    drift: rng.random_range(-DRIFT..DRIFT) * size.0,
                    behind: false,
                    throw: None,
                }
            })
            .collect();
        bricks.sort_by(|a, b| a.fall.total_cmp(&b.fall));
        // The rubble piles up in columns half a brick wide.
        let bin = size.0 / 2.0;
        let bins = (w / bin).ceil().max(1.0) as usize;
        let mut pile = vec![0.0f32; bins + 2];
        let gravity = GRAVITY * h * (speed * speed) as f32;
        for brick in &mut bricks {
            let x = brick.from.0 + brick.drift;
            let i = (x / bin).floor().clamp(0.0, (bins - 1) as f32) as usize + 1;
            let floor = h + PILE_BASE * size.1 - pile[i];
            if floor < brick.from.1 + size.1 / 2.0 {
                // Already buried: it slides down behind the rubble.
                brick.behind = true;
                brick.drop = h + size.1 - brick.from.1;
                brick.drift /= 4.0;
                brick.rest = brick.angle + (brick.rest - brick.angle) / 6.0;
            } else {
                brick.drop = floor - brick.from.1;
                let step = PILE_STEP * size.1;
                pile[i] += step;
                pile[i - 1] += step / 2.0;
                pile[i + 1] += step / 2.0;
            }
            brick.land = brick.fall + f64::from((2.0 * brick.drop / gravity).sqrt());
        }
        // The bricks sinking behind the rubble do not hold the new wall.
        let last = bricks
            .iter()
            .filter(|b| !b.behind)
            .map(|b| b.land)
            .fold(now, f64::max);
        self.debris = bricks;
        self.impact = None;
        last + PILE_REST / speed
    }

    /// Something hits the wall near the centre: the bricks are thrown out
    /// and towards the camera, the nearest first. Returns when the new wall
    /// may appear.
    fn throw_bricks(
        &mut self,
        now: f64,
        taken: Vec<(i32, (f32, f32), Photo)>,
        angle: f32,
        size: (f32, f32),
    ) -> f64 {
        let (w, h) = (self.viewport.width, self.viewport.height);
        let speed = self.speed;
        let mut rng = rand::rng();
        let hit = (
            w * rng.random_range(0.38..0.62),
            h * rng.random_range(0.38..0.62),
        );
        let far = taken
            .iter()
            .map(|t| (t.1 .0 - hit.0).hypot(t.1 .1 - hit.1))
            .fold(1.0f32, f32::max);
        let mut bricks: Vec<Brick> = taken
            .into_iter()
            .map(|(_, from, photo)| {
                let (dx, dy) = (from.0 - hit.0, from.1 - hit.1);
                let d = dx.hypot(dy);
                let near = 1.0 - d / far;
                let dir = if d > 1.0 {
                    (dx / d, dy / d)
                } else {
                    let a = rng.random_range(0.0..std::f32::consts::TAU);
                    (a.cos(), a.sin())
                };
                let push = IMPACT_SPEED * h * (0.25 + 0.75 * near) * rng.random_range(0.7..1.3);
                let lift = 0.4 * h * rng.random_range(0.0..1.0);
                let shake = now
                    + (f64::from(d / far) * IMPACT_SPREAD + rng.random_range(0.0..0.08)) / speed;
                let fall = shake + IMPACT_SHAKE / speed;
                Brick {
                    photo,
                    from,
                    size,
                    angle,
                    rest: angle,
                    shake,
                    fall,
                    land: fall + FLY_TIME / speed,
                    drop: 0.0,
                    drift: 0.0,
                    behind: false,
                    throw: Some(Throw {
                        vel: (dir.0 * push, dir.1 * push - lift),
                        spin: rng.random_range(-1.0..1.0) * 420.0 * (0.3 + near),
                        grow: IMPACT_GROW * near * near * rng.random_range(0.6..1.2),
                        gravity: GRAVITY * h,
                    }),
                }
            })
            .collect();
        // The ones flying at the camera go in front.
        bricks.sort_by(|a, b| {
            let grow = |b: &Brick| b.throw.map_or(0.0, |t| t.grow);
            grow(a).total_cmp(&grow(b))
        });
        let last = bricks.iter().map(|b| b.fall).fold(now, f64::max);
        self.debris = bricks;
        self.impact = Some((hit, now));
        last + IMPACT_REVEAL / speed
    }

    /// How far into the close-up (`0..=1`) and on which cell.
    fn close_up(&self, now: f64) -> Option<(Key, f32)> {
        let Focus::Close { key, start } = self.focus else {
            return None;
        };
        let t = (now - start) * self.speed;
        let amount = if t < ZOOM_IN {
            Easing::InOutCubic.apply(t / ZOOM_IN)
        } else if t < ZOOM_IN + HOLD_CLOSE {
            1.0
        } else {
            1.0 - Easing::InOutCubic.apply((t - ZOOM_IN - HOLD_CLOSE) / ZOOM_OUT)
        };
        Some((key, amount as f32))
    }

    /// Whether the wall stands still (during events).
    fn is_stopped(&self, now: f64) -> bool {
        match self.focus {
            Focus::Close { .. } => true,
            Focus::Collapse { reveal, .. } => now < reveal,
            _ => false,
        }
    }

    fn draw(&self, now: f64, scene: &mut Scene) {
        let reveal = match self.focus {
            Focus::Collapse { reveal, .. } => Some(reveal),
            _ => None,
        };
        if reveal.is_none_or(|reveal| now >= reveal) {
            self.draw_wall(now, reveal, scene);
        }
        if let Some(reveal) = reveal {
            self.draw_debris(now, reveal, scene);
        }
    }

    fn draw_wall(&self, now: f64, reveal: Option<f64>, scene: &mut Scene) {
        let view = self.view(now);
        let center = self.viewport.rect().center();
        let transform = view.transform(center);
        let half = world_half_extent(&self.viewport, view.angle, (0.0, 0.0));
        let scale = f64::from(view.scale);
        let visible = (half.0 / scale, half.1 / scale);
        let target = (f64::from(view.target.0), f64::from(view.target.1));
        // A straight wall is drawn in screen coordinates (zoom and drift
        // applied to each rect): any transform node, even a plain scale,
        // made GSK draw the clipped photos through offscreen images, about
        // half the rendering cost. A tilted wall needs the transform.
        let layer = scene.push_layer(1.0, None);
        let straight = view.angle == 0.0;
        let to_screen = |r: Rect| {
            if straight {
                Rect::new(
                    center.0 + (r.x - view.target.0) * view.scale,
                    center.1 + (r.y - view.target.1) * view.scale,
                    r.width * view.scale,
                    r.height * view.scale,
                )
            } else {
                r
            }
        };
        if !straight {
            layer.set_transform(transform);
        }
        let (cw, ch) = (f64::from(self.grid.cell_w), f64::from(self.grid.cell_h));
        for (key, cell) in &self.cells {
            // Relative to the origin, so f32 stays precise after hours.
            let (x, y) = self.grid.position(*key);
            let (x, y) = (x - self.origin.0, y - self.origin.1);
            let (vx, vy) = (x - target.0, y - target.1);
            if vx > visible.0 || vx + cw < -visible.0 || vy > visible.1 || vy + ch < -visible.1 {
                continue;
            }
            // After a collapse the cells come back in a diagonal wave.
            let wave = reveal.map_or(1.0, |reveal| {
                let (sx, sy) = view.screen_point(center, (x + cw / 2.0, y + ch / 2.0));
                let (w, h) = (self.viewport.width, self.viewport.height);
                // From the hit outwards, or diagonally from the top left.
                let at = match self.impact {
                    Some(((hx, hy), _)) => (sx - hx).hypot(sy - hy) / w.hypot(h) * 1.6,
                    None => 0.6 * sx / w + 0.4 * sy / h,
                };
                let start = reveal + WAVE * clamp01(f64::from(at)) / self.speed;
                fade_in(now, start, CELL_FADE / self.speed)
            });
            if wave <= 0.0 {
                continue;
            }
            let rect = Rect::new(x as f32, y as f32, self.grid.cell_w, self.grid.cell_h);
            let opacity = cell
                .photo
                .as_ref()
                .map_or(0.0, |_| fade_in(now, cell.shown, FADE_IN));
            if opacity < 1.0 {
                layer.push(SceneItem::color(PLACEHOLDER, to_screen(rect)).opacity(wave));
            }
            if let Some(photo) = &cell.photo {
                let fitted = fit_rect(photo.width(), photo.height(), rect, Fit::Cover);
                layer.push(
                    SceneItem::texture(&photo.texture, to_screen(fitted))
                        .clip(to_screen(rect))
                        .opacity(opacity * wave)
                        .filter(gsk::ScalingFilter::Trilinear),
                );
            }
        }
    }

    fn draw_debris(&self, now: f64, reveal: f64, scene: &mut Scene) {
        let fade = Easing::InOutSine.apply(progress(now, reveal, DEBRIS_FADE / self.speed)) as f32;
        if fade >= 1.0 {
            return;
        }
        let layer = scene.push_layer(1.0 - fade, None);
        if let Some((_, start)) = self.impact {
            // The screen jolts when the wall is hit.
            let t = (now - start) * self.speed;
            if (0.0..JOLT_TIME).contains(&t) {
                let amount = JOLT * self.viewport.height * (-6.0 * t).exp() as f32;
                let (dx, dy) = ((t * 61.0).sin() as f32, (t * 47.0).cos() as f32);
                layer.set_transform(
                    gsk::Transform::new()
                        .translate(&graphene::Point::new(dx * amount, dy * amount)),
                );
            }
        }
        // Bricks still on the wall, or sinking, go behind the rubble.
        let back = |b: &&Brick| now < b.fall || b.behind;
        let standing = self.debris.iter().filter(back);
        let fallen = self.debris.iter().filter(|b| !back(b));
        for brick in standing.chain(fallen) {
            let pose = brick.pose(now, self.speed);
            if pose.alpha <= 0.0 {
                continue;
            }
            let (w, h) = brick.size;
            let transform = gsk::Transform::new()
                .translate(&graphene::Point::new(
                    pose.x,
                    pose.y + DEBRIS_SINK * h * fade,
                ))
                .rotate(pose.angle)
                .scale(pose.scale, pose.scale);
            let rect = Rect::new(-w / 2.0, -h / 2.0, w, h);
            if now >= brick.fall {
                layer.push(
                    SceneItem::color(BACKGROUND, rect)
                        .shadow(Shadow::soft(0.06 * h, 0.03 * h, 0.6))
                        .transform(transform.clone())
                        .opacity(pose.alpha),
                );
            }
            let photo = &brick.photo;
            let fitted = fit_rect(photo.width(), photo.height(), rect, Fit::Cover);
            layer.push(
                SceneItem::texture(&photo.texture, fitted)
                    .clip(rect)
                    .transform(transform)
                    .opacity(pose.alpha)
                    .filter(gsk::ScalingFilter::Trilinear),
            );
        }
    }
}

impl Style for PhotoWall {
    fn id(&self) -> &'static str {
        ID
    }

    fn photo_spec(&self) -> PhotoSpec {
        if matches!(self.focus, Focus::Waiting { .. }) {
            // The photo of the next close-up.
            return PhotoSpec {
                fit: Fit::Cover,
                scale: HERO_SCALE,
            };
        }
        // Cover-fitted to a box as tall as a cell (and wider than one).
        PhotoSpec {
            fit: Fit::Cover,
            scale: (self.grid.cell_h / self.viewport.height.max(1.0)).clamp(0.1, 1.0),
        }
    }

    fn photos_needed(&self, _now: f64) -> usize {
        let hero = usize::from(matches!(self.focus, Focus::Waiting { .. }));
        (self.empty_cells() + SPARE + hero).saturating_sub(self.spare.len())
    }

    fn on_photo(&mut self, photo: Photo, now: f64) -> Result<()> {
        if matches!(self.focus, Focus::Waiting { .. }) && self.is_hero(&photo) {
            if let Some((key, tau)) = self.cell_for_close_up() {
                let cell = self.cells.entry(key).or_default();
                cell.photo = Some(photo);
                cell.shown = now;
                self.focus = Focus::Armed {
                    key,
                    at: self.travel + tau,
                };
                return Ok(());
            }
        }
        if let Some(photo) = self.fill(photo, now) {
            self.spare.push(photo);
        }
        Ok(())
    }

    fn advance(&mut self, now: f64, scene: &mut Scene) -> Result<()> {
        // At most a quarter of a second, so a stall does not jump.
        let dt = (now - self.last_now.unwrap_or(now)).clamp(0.0, 0.25);
        self.last_now = Some(now);
        self.update_heading(now);
        if !self.is_stopped(now) {
            let v = self.velocity();
            self.travel += dt;
            self.origin = (self.origin.0 + v.0 * dt, self.origin.1 + v.1 * dt);
        }
        self.update_focus(now);
        self.update_cells();
        while self.empty_cells() > 0 {
            let Some(photo) = self.spare.pop() else { break };
            if let Some(photo) = self.fill(photo, now) {
                self.spare.push(photo);
                break;
            }
        }
        scene.clear();
        scene.background = BACKGROUND;
        self.draw(now, scene);
        Ok(())
    }

    fn resize(&mut self, viewport: Viewport) -> Result<()> {
        self.viewport = viewport;
        let grid = Grid::new(&viewport);
        if grid != self.grid {
            // Keep the same world point in the middle of the screen.
            let scale = f64::from(grid.pitch_x / self.grid.pitch_x);
            self.origin = (self.origin.0 * scale, self.origin.1 * scale);
            self.pace *= scale;
            self.grid = grid;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::common::sim::Sim;
    use super::*;

    #[test]
    fn grid_fits_the_rows() {
        let vp = Viewport::default();
        let grid = Grid::new(&vp);
        assert!((grid.pitch_y * ROWS - vp.height).abs() < 1.0);
        assert!((grid.cell_w / grid.cell_h - CELL_ASPECT).abs() < 1e-4);
        assert_eq!(grid.position((0, 0)), (0.0, 0.0));
        let (x, y) = grid.position((1, 1));
        assert!((x - f64::from(grid.pitch_x + grid.stagger)).abs() < 1e-3);
        assert!((y - f64::from(grid.pitch_y)).abs() < 1e-3);
    }

    #[test]
    fn cells_in_covers_the_box() {
        let grid = Grid::new(&Viewport::default());
        let half = (900.0, 500.0);
        let keys = grid.cells_in((0.0, 0.0), half);
        assert!(
            keys.windows(2).all(|w| w[0] < w[1]),
            "sorted for binary_search"
        );
        // Every point of the box is inside some listed cell or a gap.
        let mut uncovered = 0;
        for i in 0..=40 {
            for j in 0..=40 {
                let px = -half.0 + 2.0 * half.0 * f64::from(i) / 40.0;
                let py = -half.1 + 2.0 * half.1 * f64::from(j) / 40.0;
                let inside = |key: &Key| {
                    let (x, y) = grid.position(*key);
                    px >= x - 8.0
                        && px <= x + f64::from(grid.pitch_x) + 8.0
                        && py >= y - 8.0
                        && py <= y + f64::from(grid.pitch_y) + 8.0
                };
                if !keys.iter().any(inside) {
                    uncovered += 1;
                }
            }
        }
        assert_eq!(uncovered, 0);
        // And no cell is entirely outside it.
        for key in &keys {
            let (x, y) = grid.position(*key);
            assert!(
                x <= half.0 && x + f64::from(grid.cell_w) >= -half.0,
                "{key:?}"
            );
            assert!(
                y <= half.1 && y + f64::from(grid.cell_h) >= -half.1,
                "{key:?}"
            );
        }
    }

    #[test]
    fn tilted_screen_needs_a_bigger_box() {
        let vp = Viewport::default();
        let flat = world_half_extent(&vp, 0.0, (0.0, 0.0));
        assert_eq!(flat, (960.0, 540.0));
        let tilted = world_half_extent(&vp, -8.0, (0.0, 0.0));
        assert!(tilted.0 > flat.0 * 0.99 && tilted.1 > flat.1 * 1.1);
    }

    #[test]
    fn asks_for_small_textures() {
        let style = PhotoWall::new(&StyleContext::new(Viewport::default(), 1.0));
        let spec = style.photo_spec();
        assert_eq!(spec.fit, Fit::Cover);
        assert!(spec.scale > 0.25 && spec.scale < 0.32, "{spec:?}");
        // Every cell around the screen wants a photo at first.
        let wanted = style.photos_needed(0.0);
        assert_eq!(wanted, style.cells.len() + SPARE);
        assert!((30..90).contains(&wanted), "{wanted}");
    }

    fn big_photo() -> Photo {
        use glib::prelude::*;
        use gtk::glib;
        let (w, h) = (1300, 800);
        let bytes = glib::Bytes::from_owned(vec![90u8; w * h * 4]);
        let texture = gdk::MemoryTexture::new(
            w as i32,
            h as i32,
            gdk::MemoryFormat::R8g8b8a8,
            &bytes,
            w * 4,
        );
        Photo::new(
            texture.upcast(),
            std::sync::Arc::from(std::path::Path::new("/photos/big.jpg")),
        )
    }

    #[test]
    fn close_up_on_a_sharp_photo() {
        let mut wall = PhotoWall::new(&StyleContext::new(Viewport::default(), 1.0));
        let mut scene = Scene::new();
        let mut now = 0.0;
        let mut next = 0;
        // Until the large photo is asked for and placed off screen.
        while !matches!(wall.focus, Focus::Armed { .. }) {
            assert!(
                !matches!(wall.focus, Focus::Waiting { .. })
                    || wall.photo_spec().scale == HERO_SCALE
            );
            step(&mut wall, now, &mut next, &mut scene);
            now += 0.1;
            assert!(now < 120.0, "no close-up armed");
        }
        let Focus::Armed { key, .. } = wall.focus else {
            unreachable!()
        };
        assert!(!wall.is_visible(key), "the swap must happen off screen");
        // It travels to the centre, then the camera zooms in and the wall stops.
        while !matches!(wall.focus, Focus::Close { .. }) {
            step(&mut wall, now, &mut next, &mut scene);
            now += 0.1;
            assert!(now < 200.0, "close-up never started");
        }
        let origin = wall.origin;
        let mut most = 0.0f32;
        while matches!(wall.focus, Focus::Close { .. }) {
            most = most.max(wall.close_up(now).map_or(0.0, |c| c.1));
            step(&mut wall, now, &mut next, &mut scene);
            assert_eq!(wall.origin, origin, "the wall moves during the close-up");
            now += 0.1;
        }
        assert!(most > 0.99, "{most}");
        // The photo was near the centre when the camera stopped.
        let q = wall.center_of(key);
        assert!(q.0.hypot(q.1) < f64::from(wall.grid.pitch_x), "{q:?}");
        assert!(matches!(wall.focus, Focus::Idle { .. }));
        assert_eq!(wall.photo_spec().fit, Fit::Cover);
        assert!(wall.photo_spec().scale < 0.4);
    }

    #[test]
    fn cells_are_recycled() {
        let mut sim = Sim::new(ID, Viewport::new(1536.0, 864.0, 1.25), 1.6);
        sim.run(20.0, 1.0 / 30.0);
        let initial = sim.delivered;
        let alive_start = sim.alive();
        // Ten minutes of drifting.
        sim.run(600.0, 0.1);
        assert_eq!(sim.empty_frames, 0);
        // New photos keep arriving for the cells coming in…
        assert!(
            sim.delivered > initial * 3,
            "{} vs {initial}",
            sim.delivered
        );
        // …while the number kept stays the same (twice that while a
        // collapse holds the old photos as rubble).
        assert!(
            sim.max_alive <= 2 * alive_start + 12,
            "{} vs {alive_start}",
            sim.max_alive
        );
        assert!(sim.alive() <= 2 * alive_start + 12);
    }

    /// Feeds the wall like the engine (large photos when asked for one)
    /// and advances it one frame.
    fn step(wall: &mut PhotoWall, now: f64, next: &mut usize, scene: &mut Scene) {
        for _ in 0..wall.photos_needed(now) {
            if matches!(wall.focus, Focus::Waiting { .. }) {
                wall.on_photo(big_photo(), now).unwrap();
            } else {
                wall.on_photo(super::super::common::sim::photo(*next), now)
                    .unwrap();
                *next += 1;
            }
        }
        wall.advance(now, scene).unwrap();
    }

    /// Whether the screen point (`sx`, `sy`) shows a cell with a photo (or
    /// the gap next to one) in `view`.
    fn covered(wall: &PhotoWall, view: View, sx: f64, sy: f64) -> bool {
        let (cx, cy) = wall.viewport.rect().center();
        let (s, c) = f64::from(-view.angle.to_radians()).sin_cos();
        let (dx, dy) = (sx - f64::from(cx), sy - f64::from(cy));
        let k = f64::from(view.scale);
        let wx = (dx * c - dy * s) / k + f64::from(view.target.0) + wall.origin.0;
        let wy = (dx * s + dy * c) / k + f64::from(view.target.1) + wall.origin.1;
        let gap = f64::from(wall.grid.pitch_x - wall.grid.cell_w) + 0.5;
        wall.cells.iter().any(|(key, cell)| {
            let (x, y) = wall.grid.position(*key);
            cell.photo.is_some()
                && wx >= x - gap
                && wx <= x + f64::from(wall.grid.pitch_x)
                && wy >= y - gap
                && wy <= y + f64::from(wall.grid.pitch_y)
        })
    }

    #[test]
    fn the_screen_is_always_covered() {
        // Tilted, breathing, turning and zooming in, no corner of the
        // screen shows the background (outside of a collapse).
        for (w, h) in [
            (1920.0, 1080.0),
            (1536.0, 864.0),
            (2560.0, 1080.0),
            (1280.0, 1024.0),
        ] {
            for phase in [0.0, 0.4, 0.8] {
                let mut ctx = StyleContext::new(Viewport::new(w, h, 1.0), 1.0);
                ctx.phase = phase;
                let mut wall = PhotoWall::new(&ctx);
                let mut scene = Scene::new();
                let (mut now, mut next, mut close_ups) = (0.0, 0, 0);
                while now < 240.0 {
                    step(&mut wall, now, &mut next, &mut scene);
                    close_ups += usize::from(wall.close_up(now).is_some_and(|c| c.1 > 0.99));
                    if now > 3.0 && !matches!(wall.focus, Focus::Collapse { .. }) {
                        let view = wall.view(now);
                        for i in 0..=16 {
                            for j in 0..=16 {
                                let sx = f64::from(w) * f64::from(i) / 16.0;
                                let sy = f64::from(h) * f64::from(j) / 16.0;
                                assert!(
                                    covered(&wall, view, sx, sy),
                                    "{w}x{h} phase {phase} at {now:.1}: ({sx}, {sy}) {:?}",
                                    wall.focus
                                );
                            }
                        }
                    }
                    now += 0.1;
                }
                assert!(close_ups > 0, "{w}x{h} phase {phase}: no close-up");
            }
        }
    }

    #[test]
    fn the_wall_crumbles_and_comes_back() {
        let mut wall = PhotoWall::new(&StyleContext::new(Viewport::default(), 1.0));
        let mut scene = Scene::new();
        let (mut now, mut next) = (0.0, 0);
        // An impact first, rows falling the next time.
        for impact in [true, false] {
            while !matches!(wall.focus, Focus::Collapse { .. }) {
                step(&mut wall, now, &mut next, &mut scene);
                now += 0.1;
                assert!(now < 200.0, "no collapse");
            }
            let Focus::Collapse { reveal, .. } = wall.focus else {
                unreachable!()
            };
            let bricks = wall.debris.len();
            assert!((15..60).contains(&bricks), "{bricks}");
            assert_eq!(wall.impact.is_some(), impact);
            for brick in &wall.debris {
                assert!(brick.shake < brick.fall && brick.fall < brick.land);
                assert_eq!(brick.throw.is_some(), impact);
                if impact {
                    // Thrown out, gone by the time the rubble fades.
                    let end = brick.pose(brick.land, 1.0);
                    assert!(end.alpha < 1e-3, "{end:?}");
                    assert!(brick.fall < reveal);
                } else {
                    // Falls to the bottom, top rows first.
                    assert!(brick.behind || brick.land <= reveal);
                    assert!(brick.from.1 + brick.drop > wall.viewport.height * 0.5);
                }
            }
            let origin = wall.origin;
            let mut seen_bricks = 0;
            while matches!(wall.focus, Focus::Collapse { .. }) {
                step(&mut wall, now, &mut next, &mut scene);
                if now < reveal {
                    assert_eq!(wall.origin, origin, "the wall moves while it crumbles");
                    seen_bricks = seen_bricks.max(scene.item_count());
                }
                now += 0.1;
            }
            assert!(
                seen_bricks >= bricks,
                "{seen_bricks} items for {bricks} bricks"
            );
            // The rubble is gone and the wall is back, full of new photos.
            assert!(wall.debris.is_empty());
            assert!(wall.impact.is_none());
            assert!(matches!(wall.focus, Focus::Idle { .. }));
            let view = wall.view(now);
            assert!(covered(&wall, view, 10.0, 10.0));
            assert!(covered(&wall, view, 1910.0, 1070.0));
        }
    }

    #[test]
    fn the_heading_turns_smoothly() {
        let mut wall = PhotoWall::new(&StyleContext::new(Viewport::default(), 1.0));
        let mut scene = Scene::new();
        let (mut now, mut next) = (0.0, 0);
        let first = wall.heading;
        let mut last = first;
        let mut turned = 0.0f64;
        while now < 400.0 {
            step(&mut wall, now, &mut next, &mut scene);
            let delta = wall.heading - last;
            // rem_euclid at the start of a turn may wrap by a full circle.
            let delta = (delta + PI).rem_euclid(TAU) - PI;
            assert!(delta.abs() < 0.05, "jump of {delta} at {now}");
            turned += delta.abs();
            last = wall.heading;
            now += 0.1;
        }
        assert!(turned > 2.0, "{turned}");
    }
}
