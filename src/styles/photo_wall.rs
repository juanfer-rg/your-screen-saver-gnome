//! Photo Wall: an endless wall of small photos, slightly tilted, drifting
//! diagonally. Cells that leave the screen are forgotten (their textures
//! freed) and new ones get fresh photos before they come in.
//!
//! The wall lives in its own plane ("world" coordinates, logical pixels):
//! cell (`col`, `row`) sits at `col · pitch_x + row · stagger`, `row ·
//! pitch_y`. The world point `origin` is drawn at the centre of the screen,
//! rotated by [`ANGLE`]; `origin` moves along [`DIRECTION`] over time.
//!
//! Every so often the camera stops on one photo: it zooms in until the photo
//! fills most of the screen, straightens it, holds, and goes back. That
//! photo is asked for at a large size beforehand and put in a cell that is
//! still off screen, so it is sharp and no photo visibly changes.

use std::collections::BTreeMap;

use anyhow::Result;
use gtk::{gdk, graphene, gsk};

use super::common::{fade_in, PhotoQueue};
use super::{Easing, Fit, Photo, PhotoSpec, Scene, SceneItem, Style, StyleContext, Viewport};
use crate::saver::geometry::{fit_rect, Rect};

pub const ID: &str = "photo_wall";

/// Rows of photos on the screen height.
const ROWS: f32 = 3.4;
/// Width / height of a cell.
const CELL_ASPECT: f32 = 4.0 / 3.0;
/// Each row is shifted by this fraction of a cell (brick pattern).
const STAGGER: f32 = 0.38;
/// Tilt of the wall, degrees.
const ANGLE: f32 = -8.0;
/// Direction the wall moves to (world coordinates; the photos travel the
/// other way on screen).
const DIRECTION: (f64, f64) = (1.0, 0.45);
/// Seconds to travel one cell width (medium speed).
const SECONDS_PER_CELL: f64 = 9.0;
/// Cells this far (in cells) outside the screen get their photo ahead of
/// time; cells farther than [`KEEP_MARGIN`] are dropped.
const LOAD_MARGIN: f32 = 0.6;
const KEEP_MARGIN: f32 = 1.2;
/// Spare photos kept for the cells that come next.
const SPARE: usize = 2;
const FADE_IN: f64 = 0.8;

/// Seconds between close-ups, and of zooming in, holding and zooming out
/// (medium speed).
const FOCUS_EVERY: f64 = 26.0;
const ZOOM_IN: f64 = 2.6;
const HOLD: f64 = 5.0;
const ZOOM_OUT: f64 = 2.6;
/// A close-up photo fills this much of the screen height.
const FOCUS_HEIGHT: f32 = 0.74;
/// Give up waiting for the large photo after this long (seconds).
const HERO_WAIT: f64 = 8.0;
/// Size of the large photo (fraction of the screen, cover-fitted).
const HERO_SCALE: f32 = 0.85;

const BACKGROUND: gdk::RGBA = gdk::RGBA::new(0.03, 0.03, 0.035, 1.0);
const PLACEHOLDER: gdk::RGBA = gdk::RGBA::new(0.1, 0.1, 0.11, 1.0);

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

/// The close-up cycle.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Focus {
    /// Next close-up at this time.
    Idle { next: f64 },
    /// Asked for a large photo at this time.
    Waiting { since: f64 },
    /// The large photo is in cell `key`, which reaches the centre around
    /// `at` (wall time, see `PhotoWall::travel`).
    Armed { key: Key, at: f64 },
    /// Zooming on `key` since `start`.
    Close { key: Key, start: f64 },
}

#[derive(Debug, Default)]
struct Cell {
    photo: Option<Photo>,
    shown: f64,
}

pub struct PhotoWall {
    viewport: Viewport,
    grid: Grid,
    /// World units per second.
    velocity: (f64, f64),
    start_origin: (f64, f64),
    origin: (f64, f64),
    cells: BTreeMap<Key, Cell>,
    spare: PhotoQueue,
    speed: f64,
    /// Seconds the wall has moved (it stops during close-ups).
    travel: f64,
    last_now: Option<f64>,
    focus: Focus,
}

pub fn new(ctx: &StyleContext) -> Result<Box<dyn Style>> {
    Ok(Box::new(PhotoWall::new(ctx)))
}

impl PhotoWall {
    fn new(ctx: &StyleContext) -> Self {
        let grid = Grid::new(&ctx.viewport);
        let norm = DIRECTION.0.hypot(DIRECTION.1);
        let speed = f64::from(grid.pitch_x) / SECONDS_PER_CELL * ctx.speed;
        // Each monitor starts at another part of the wall.
        let start = (ctx.phase * 7.3 * f64::from(grid.pitch_x), 0.0);
        let mut wall = Self {
            viewport: ctx.viewport,
            grid,
            velocity: (DIRECTION.0 / norm * speed, DIRECTION.1 / norm * speed),
            start_origin: start,
            origin: start,
            cells: BTreeMap::new(),
            spare: PhotoQueue::new(SPARE),
            speed: ctx.speed,
            travel: 0.0,
            last_now: None,
            focus: Focus::Idle {
                next: FOCUS_EVERY * (0.7 + 0.5 * ctx.phase) / ctx.speed,
            },
        };
        wall.update_cells();
        wall
    }

    fn margin(&self, cells: f32) -> (f32, f32) {
        (self.grid.pitch_x * cells, self.grid.pitch_y * cells)
    }

    /// Adds the cells about to come in and forgets the ones that left.
    fn update_cells(&mut self) {
        let keep = world_half_extent(&self.viewport, ANGLE, self.margin(KEEP_MARGIN));
        let load = world_half_extent(&self.viewport, ANGLE, self.margin(LOAD_MARGIN));
        let keep: Vec<Key> = self.grid.cells_in(self.origin, keep);
        self.cells.retain(|key, _| keep.binary_search(key).is_ok());
        for key in self.grid.cells_in(self.origin, load) {
            self.cells.entry(key).or_default();
        }
    }

    /// The empty cell that will be (or is) closest to the screen centre.
    fn most_urgent_empty(&self) -> Option<Key> {
        let (cw, ch) = (f64::from(self.grid.cell_w), f64::from(self.grid.cell_h));
        self.cells
            .iter()
            .filter(|(_, cell)| cell.photo.is_none())
            .map(|(key, _)| {
                let (x, y) = self.grid.position(*key);
                let (dx, dy) = (x + cw / 2.0 - self.origin.0, y + ch / 2.0 - self.origin.1);
                (*key, dx * dx + dy * dy)
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(key, _)| key)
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

    /// Whether any part of cell `key` is on screen (without a close-up).
    fn is_visible(&self, key: Key) -> bool {
        let visible = world_half_extent(&self.viewport, ANGLE, (0.0, 0.0));
        let (x, y) = self.center_of(key);
        let (hw, hh) = (
            f64::from(self.grid.cell_w) / 2.0,
            f64::from(self.grid.cell_h) / 2.0,
        );
        x - hw < visible.0 && x + hw > -visible.0 && y - hh < visible.1 && y + hh > -visible.1
    }

    /// The off-screen cell ahead that will pass closest to the centre of
    /// the screen, and in how many seconds of travel.
    fn cell_for_close_up(&self) -> Option<(Key, f64)> {
        let v = self.velocity;
        let speed2 = v.0 * v.0 + v.1 * v.1;
        if speed2 <= 0.0 {
            return None;
        }
        self.cells
            .keys()
            .filter(|key| !self.is_visible(**key))
            .filter_map(|key| {
                let q = self.center_of(*key);
                let tau = (q.0 * v.0 + q.1 * v.1) / speed2;
                let miss = (q.0 - v.0 * tau).hypot(q.1 - v.1 * tau);
                (tau > 0.0).then_some((*key, tau, miss))
            })
            .min_by(|a, b| a.2.total_cmp(&b.2).then(a.1.total_cmp(&b.1)))
            .map(|(key, tau, _)| (key, tau))
    }

    fn is_hero(&self, photo: &Photo) -> bool {
        let (_, device_h) = self.viewport.device_size();
        photo.height() >= device_h as f32 * 0.5
    }

    /// Advances the close-up cycle.
    fn update_focus(&mut self, now: f64) {
        let total = (ZOOM_IN + HOLD + ZOOM_OUT) / self.speed;
        let idle = |now: f64| Focus::Idle {
            next: now + FOCUS_EVERY / self.speed,
        };
        self.focus = match self.focus {
            Focus::Idle { next } if now >= next => Focus::Waiting { since: now },
            Focus::Waiting { since } if now >= since + HERO_WAIT => idle(now),
            Focus::Armed { key, .. } if !self.cells.contains_key(&key) => idle(now),
            Focus::Armed { key, at } if self.travel >= at => Focus::Close { key, start: now },
            Focus::Close { start, .. } if now >= start + total => idle(now),
            other => other,
        };
    }

    /// How far into the close-up (`0..=1`) and on which cell.
    fn close_up(&self, now: f64) -> Option<(Key, f32)> {
        let Focus::Close { key, start } = self.focus else {
            return None;
        };
        let t = (now - start) * self.speed;
        let amount = if t < ZOOM_IN {
            Easing::InOutCubic.apply(t / ZOOM_IN)
        } else if t < ZOOM_IN + HOLD {
            1.0
        } else {
            1.0 - Easing::InOutCubic.apply((t - ZOOM_IN - HOLD) / ZOOM_OUT)
        };
        Some((key, amount as f32))
    }

    fn draw(&self, now: f64, scene: &mut Scene) {
        let (cx, cy) = self.viewport.rect().center();
        let (angle, scale, target) = match self.close_up(now) {
            Some((key, f)) => {
                let q = self.center_of(key);
                let full = FOCUS_HEIGHT * self.viewport.height / self.grid.cell_h;
                (
                    ANGLE * (1.0 - f),
                    1.0 + (full - 1.0) * f,
                    ((q.0 as f32) * f, (q.1 as f32) * f),
                )
            }
            None => (ANGLE, 1.0, (0.0, 0.0)),
        };
        let transform = gsk::Transform::new()
            .translate(&graphene::Point::new(cx, cy))
            .rotate(angle)
            .scale(scale, scale)
            .translate(&graphene::Point::new(-target.0, -target.1));
        let half = world_half_extent(&self.viewport, angle, (0.0, 0.0));
        let visible = (half.0 / f64::from(scale), half.1 / f64::from(scale));
        let target = (f64::from(target.0), f64::from(target.1));
        let layer = scene.push_layer(1.0, None);
        let (cw, ch) = (f64::from(self.grid.cell_w), f64::from(self.grid.cell_h));
        for (key, cell) in &self.cells {
            // Relative to the origin, so f32 stays precise after hours.
            let (x, y) = self.grid.position(*key);
            let (x, y) = (x - self.origin.0, y - self.origin.1);
            let (vx, vy) = (x - target.0, y - target.1);
            if vx > visible.0 || vx + cw < -visible.0 || vy > visible.1 || vy + ch < -visible.1 {
                continue;
            }
            let rect = Rect::new(x as f32, y as f32, self.grid.cell_w, self.grid.cell_h);
            let opacity = cell
                .photo
                .as_ref()
                .map_or(0.0, |_| fade_in(now, cell.shown, FADE_IN));
            if opacity < 1.0 {
                layer.push(SceneItem::color(PLACEHOLDER, rect).transform(transform.clone()));
            }
            if let Some(photo) = &cell.photo {
                let fitted = fit_rect(photo.width(), photo.height(), rect, Fit::Cover);
                layer.push(
                    SceneItem::texture(&photo.texture, fitted)
                        .clip(rect)
                        .transform(transform.clone())
                        .opacity(opacity)
                        .filter(gsk::ScalingFilter::Trilinear),
                );
            }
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
                if let Some(cell) = self.cells.get_mut(&key) {
                    cell.photo = Some(photo);
                    cell.shown = now;
                    self.focus = Focus::Armed {
                        key,
                        at: self.travel + tau,
                    };
                    return Ok(());
                }
            }
        }
        if let Some(photo) = self.fill(photo, now) {
            self.spare.push(photo);
        }
        Ok(())
    }

    fn advance(&mut self, now: f64, scene: &mut Scene) -> Result<()> {
        let dt = (now - self.last_now.unwrap_or(now)).max(0.0);
        self.last_now = Some(now);
        // The wall stands still during a close-up.
        if !matches!(self.focus, Focus::Close { .. }) {
            self.travel += dt;
        }
        self.update_focus(now);
        self.origin = (
            self.start_origin.0 + self.velocity.0 * self.travel,
            self.start_origin.1 + self.velocity.1 * self.travel,
        );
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
            self.start_origin = (self.start_origin.0 * scale, self.start_origin.1 * scale);
            self.velocity = (self.velocity.0 * scale, self.velocity.1 * scale);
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
        let tilted = world_half_extent(&vp, ANGLE, (0.0, 0.0));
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
        let step = |wall: &mut PhotoWall, now: f64, next: &mut usize, scene: &mut Scene| {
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
        };
        // Until the large photo is asked for and placed off screen.
        while !matches!(wall.focus, Focus::Armed { .. }) {
            assert!(
                !matches!(wall.focus, Focus::Waiting { .. })
                    || wall.photo_spec().scale == HERO_SCALE
            );
            step(&mut wall, now, &mut next, &mut scene);
            now += 0.1;
            assert!(now < 60.0, "no close-up armed");
        }
        let Focus::Armed { key, .. } = wall.focus else {
            unreachable!()
        };
        assert!(!wall.is_visible(key), "the swap must happen off screen");
        // It travels to the centre, then the camera zooms in and the wall stops.
        while !matches!(wall.focus, Focus::Close { .. }) {
            step(&mut wall, now, &mut next, &mut scene);
            now += 0.1;
            assert!(now < 120.0, "close-up never started");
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
        // …while the number kept stays the same.
        assert!(
            sim.max_alive <= alive_start + 12,
            "{} vs {alive_start}",
            sim.max_alive
        );
        assert!(sim.alive() <= alive_start + 12);
    }
}
