//! Photo Wall: an endless wall of small photos, slightly tilted, drifting
//! diagonally. Cells that leave the screen are forgotten (their textures
//! freed) and new ones get fresh photos before they come in.
//!
//! The wall lives in its own plane ("world" coordinates, logical pixels):
//! cell (`col`, `row`) sits at `col · pitch_x + row · stagger`, `row ·
//! pitch_y`. The world point `origin` is drawn at the centre of the screen,
//! rotated by [`ANGLE`]; `origin` moves along [`DIRECTION`] over time.

use std::collections::BTreeMap;

use anyhow::Result;
use gtk::{gdk, graphene, gsk};

use super::common::{fade_in, PhotoQueue};
use super::{Fit, Photo, PhotoSpec, Scene, SceneItem, Style, StyleContext, Viewport};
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

    fn draw(&self, now: f64, scene: &mut Scene) {
        let (cx, cy) = self.viewport.rect().center();
        let transform = gsk::Transform::new()
            .translate(&graphene::Point::new(cx, cy))
            .rotate(ANGLE);
        let visible = world_half_extent(&self.viewport, ANGLE, (0.0, 0.0));
        let layer = scene.push_layer(1.0, None);
        let (cw, ch) = (f64::from(self.grid.cell_w), f64::from(self.grid.cell_h));
        for (key, cell) in &self.cells {
            // Relative to the origin, so f32 stays precise after hours.
            let (x, y) = self.grid.position(*key);
            let (x, y) = (x - self.origin.0, y - self.origin.1);
            if x > visible.0 || x + cw < -visible.0 || y > visible.1 || y + ch < -visible.1 {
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
        // Cover-fitted to a box as tall as a cell (and wider than one).
        PhotoSpec {
            fit: Fit::Cover,
            scale: (self.grid.cell_h / self.viewport.height.max(1.0)).clamp(0.1, 1.0),
        }
    }

    fn photos_needed(&self, _now: f64) -> usize {
        (self.empty_cells() + SPARE).saturating_sub(self.spare.len())
    }

    fn on_photo(&mut self, photo: Photo, now: f64) -> Result<()> {
        if let Some(photo) = self.fill(photo, now) {
            self.spare.push(photo);
        }
        Ok(())
    }

    fn advance(&mut self, now: f64, scene: &mut Scene) -> Result<()> {
        self.origin = (
            self.start_origin.0 + self.velocity.0 * now,
            self.start_origin.1 + self.velocity.1 * now,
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
