//! Shifting Tiles: the screen is a mosaic of small and a few large tiles.
//! Every couple of seconds one tile changes to another photo, flipping over
//! in 3D or sliding the new photo in.

use anyhow::Result;
use gtk::{gdk, graphene, gsk};
use rand::{Rng, RngExt};

use super::common::{fade_in, PhotoQueue};
use super::{Easing, Fit, Photo, PhotoSpec, Scene, SceneItem, Style, StyleContext, Viewport};
use crate::saver::easing::progress;
use crate::saver::geometry::{fit_rect, inset_tile, panel_gap, Rect};
use crate::saver::scene::transform_around;

pub const ID: &str = "shifting_tiles";

/// Rows of unit tiles; the columns follow the screen shape (square-ish).
const UNIT_ROWS: usize = 4;
/// Chance of a 2×2 tile wherever one fits, and how many at most.
const BIG_CHANCE: f64 = 0.3;
const MAX_BIG: usize = 3;
/// Seconds between changes, and of a flip / slide (medium speed).
const INTERVAL: f64 = 2.4;
const FLIP: f64 = 1.3;
const SLIDE: f64 = 1.0;
/// Photos kept ready for the next changes.
const QUEUE: usize = 2;
const FADE_IN: f64 = 0.8;
/// A changing tile is picked among this many that changed longest ago.
const OLDEST: usize = 4;

const BACKGROUND: gdk::RGBA = gdk::RGBA::new(0.0, 0.0, 0.0, 1.0);
const PLACEHOLDER: gdk::RGBA = gdk::RGBA::new(0.08, 0.08, 0.09, 1.0);

/// A tile of the mosaic, in grid units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Block {
    col: usize,
    row: usize,
    size: usize,
}

/// Columns for a screen with aspect `aspect` (square-ish units).
fn unit_cols(aspect: f32) -> usize {
    ((UNIT_ROWS as f32 * aspect).round() as usize).max(1)
}

/// Covers a `cols` × `rows` grid with 1×1 blocks and up to `max_big` 2×2
/// ones (each placed with probability `chance` where it fits). Every unit
/// belongs to exactly one block.
fn pack<R: Rng + ?Sized>(
    cols: usize,
    rows: usize,
    rng: &mut R,
    chance: f64,
    max_big: usize,
) -> Vec<Block> {
    let mut used = vec![false; cols * rows];
    let mut blocks = Vec::new();
    let mut big = 0;
    for row in 0..rows {
        for col in 0..cols {
            if used[row * cols + col] {
                continue;
            }
            let fits = col + 1 < cols
                && row + 1 < rows
                && !used[row * cols + col + 1]
                && !used[(row + 1) * cols + col]
                && !used[(row + 1) * cols + col + 1];
            let size = if fits && big < max_big && rng.random_bool(chance) {
                big += 1;
                2
            } else {
                1
            };
            for r in row..row + size {
                for c in col..col + size {
                    used[r * cols + c] = true;
                }
            }
            blocks.push(Block { col, row, size });
        }
    }
    blocks
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    /// Turns around the vertical (`horizontal = true`) or horizontal axis.
    Flip { horizontal: bool, dir: f32 },
    /// The new photo comes from `side` (unit vector) and pushes the old one.
    Slide { side: (f32, f32) },
}

#[derive(Debug)]
struct Transition {
    kind: Kind,
    start: f64,
    duration: f64,
    new: Photo,
}

#[derive(Debug)]
struct Tile {
    block: Block,
    photo: Option<Photo>,
    shown: f64,
    changed: f64,
    transition: Option<Transition>,
}

pub struct ShiftingTiles {
    viewport: Viewport,
    speed: f64,
    cols: usize,
    tiles: Vec<Tile>,
    queue: PhotoQueue,
    next_change: f64,
}

pub fn new(ctx: &StyleContext) -> Result<Box<dyn Style>> {
    Ok(Box::new(ShiftingTiles::new(ctx)))
}

fn tiles_for(blocks: Vec<Block>) -> Vec<Tile> {
    blocks
        .into_iter()
        .map(|block| Tile {
            block,
            photo: None,
            shown: 0.0,
            changed: 0.0,
            transition: None,
        })
        .collect()
}

impl ShiftingTiles {
    fn new(ctx: &StyleContext) -> Self {
        let vp = ctx.viewport;
        let cols = unit_cols(vp.width / vp.height.max(1.0));
        let blocks = pack(cols, UNIT_ROWS, &mut rand::rng(), BIG_CHANCE, MAX_BIG);
        Self {
            viewport: vp,
            speed: ctx.speed,
            cols,
            tiles: tiles_for(blocks),
            queue: PhotoQueue::new(QUEUE),
            // Monitors start changing at different moments.
            next_change: INTERVAL / ctx.speed * (1.0 + ctx.phase),
        }
    }

    fn empty_tiles(&self) -> usize {
        self.tiles.iter().filter(|t| t.photo.is_none()).count()
    }

    fn on_screen(tiles: &[Tile], photo: &Photo) -> bool {
        tiles.iter().any(|t| {
            t.photo.as_ref().is_some_and(|p| p.path == photo.path)
                || t.transition
                    .as_ref()
                    .is_some_and(|tr| tr.new.path == photo.path)
        })
    }

    /// Puts `photo` in a random empty tile; gives it back if there is none.
    fn fill(&mut self, photo: Photo, now: f64) -> Option<Photo> {
        let empty: Vec<usize> = (0..self.tiles.len())
            .filter(|&i| self.tiles[i].photo.is_none())
            .collect();
        if empty.is_empty() {
            return Some(photo);
        }
        let tile = &mut self.tiles[empty[rand::rng().random_range(0..empty.len())]];
        tile.photo = Some(photo);
        tile.shown = now;
        tile.changed = now;
        None
    }

    fn update(&mut self, now: f64) {
        for tile in &mut self.tiles {
            if let Some(tr) = &tile.transition {
                if now >= tr.start + tr.duration {
                    let tr = tile.transition.take().expect("checked");
                    tile.photo = Some(tr.new);
                    tile.changed = now;
                }
            }
        }
        if now < self.next_change || self.empty_tiles() > 0 || self.queue.is_empty() {
            return;
        }
        let mut rng = rand::rng();
        let mut idle: Vec<usize> = (0..self.tiles.len())
            .filter(|&i| self.tiles[i].transition.is_none())
            .collect();
        if idle.is_empty() {
            return;
        }
        idle.sort_by(|&a, &b| self.tiles[a].changed.total_cmp(&self.tiles[b].changed));
        let index = idle[rng.random_range(0..idle.len().min(OLDEST))];
        let Some(new) = self.queue.pop_unlike(|p| Self::on_screen(&self.tiles, p)) else {
            return;
        };
        let sign = if rng.random_bool(0.5) { 1.0 } else { -1.0 };
        let (kind, duration) = if rng.random_bool(0.6) {
            (
                Kind::Flip {
                    horizontal: rng.random_bool(0.5),
                    dir: sign,
                },
                FLIP,
            )
        } else {
            let side = if rng.random_bool(0.5) {
                (sign, 0.0)
            } else {
                (0.0, sign)
            };
            (Kind::Slide { side }, SLIDE)
        };
        self.tiles[index].transition = Some(Transition {
            kind,
            start: now,
            duration: duration / self.speed,
            new,
        });
        self.next_change = now + INTERVAL / self.speed * rng.random_range(0.7..1.3);
    }

    fn tile_rect(&self, block: Block) -> Rect {
        let vp = self.viewport;
        let (uw, uh) = (vp.width / self.cols as f32, vp.height / UNIT_ROWS as f32);
        let rect = Rect::new(
            block.col as f32 * uw,
            block.row as f32 * uh,
            block.size as f32 * uw,
            block.size as f32 * uh,
        );
        inset_tile(rect, vp.rect(), panel_gap(vp.height) * 1.5)
    }

    fn photo_item(photo: &Photo, tile: Rect, offset: (f32, f32)) -> SceneItem {
        let r = fit_rect(photo.width(), photo.height(), tile, Fit::Cover);
        SceneItem::texture(
            &photo.texture,
            Rect::new(r.x + offset.0, r.y + offset.1, r.width, r.height),
        )
        .clip(tile)
        .filter(gsk::ScalingFilter::Trilinear)
    }

    fn draw(&self, now: f64, scene: &mut Scene) {
        let layer = scene.push_layer(1.0, None);
        for tile in &self.tiles {
            let rect = self.tile_rect(tile.block);
            let Some(photo) = &tile.photo else {
                layer.push(SceneItem::color(PLACEHOLDER, rect));
                continue;
            };
            let Some(tr) = &tile.transition else {
                let opacity = fade_in(now, tile.shown, FADE_IN);
                if opacity < 1.0 {
                    layer.push(SceneItem::color(PLACEHOLDER, rect));
                }
                layer.push(Self::photo_item(photo, rect, (0.0, 0.0)).opacity(opacity));
                continue;
            };
            let p = progress(now, tr.start, tr.duration);
            match tr.kind {
                Kind::Flip { horizontal, dir } => {
                    let angle = 180.0 * Easing::InOutSine.apply(p) as f32 * dir;
                    let (shown, angle) = if angle.abs() <= 90.0 {
                        (photo, angle)
                    } else {
                        (&tr.new, angle - 180.0 * dir)
                    };
                    let axis = if horizontal {
                        graphene::Vec3::y_axis()
                    } else {
                        graphene::Vec3::x_axis()
                    };
                    let (cx, cy) = rect.center();
                    let depth = 4.0 * rect.width.max(rect.height);
                    // Shrink the tile as its near edge comes forward, so it
                    // never grows past its own box: GSK draws a 3D-transformed
                    // item wrongly where it crosses the screen edge.
                    let half = if horizontal { rect.width } else { rect.height } / 2.0;
                    let k = 1.0 - half * angle.to_radians().sin().abs() / depth;
                    let transform = transform_around(cx, cy, |t| {
                        t.perspective(depth).rotate_3d(angle, &axis).scale(k, k)
                    });
                    layer.push(
                        Self::photo_item(shown, rect, (0.0, 0.0)).transform(transform.clone()),
                    );
                    // Darker while edge-on, as if lit from the front.
                    let shade = 0.5 * angle.to_radians().sin().abs();
                    layer.push(
                        SceneItem::color(gdk::RGBA::new(0.0, 0.0, 0.0, shade), rect)
                            .transform(transform),
                    );
                }
                Kind::Slide { side } => {
                    let e = Easing::InOutCubic.apply(p) as f32;
                    let (w, h) = (rect.width, rect.height);
                    let old = (-side.0 * e * w, -side.1 * e * h);
                    let new = (side.0 * (1.0 - e) * w, side.1 * (1.0 - e) * h);
                    layer.push(Self::photo_item(photo, rect, old));
                    layer.push(Self::photo_item(&tr.new, rect, new));
                }
            }
        }
    }
}

impl Style for ShiftingTiles {
    fn id(&self) -> &'static str {
        ID
    }

    fn photo_spec(&self) -> PhotoSpec {
        // Enough for the large (2×2) tiles; small ones scale down.
        PhotoSpec {
            fit: Fit::Cover,
            scale: 2.0 / UNIT_ROWS as f32,
        }
    }

    fn photos_needed(&self, _now: f64) -> usize {
        (self.empty_tiles() + QUEUE).saturating_sub(self.queue.len())
    }

    fn on_photo(&mut self, photo: Photo, now: f64) -> Result<()> {
        if let Some(photo) = self.fill(photo, now) {
            self.queue.push(photo);
        }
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
        let cols = unit_cols(viewport.width / viewport.height.max(1.0));
        if cols != self.cols {
            // A different shape: a new mosaic with the same photos.
            self.cols = cols;
            let old = std::mem::replace(
                &mut self.tiles,
                tiles_for(pack(cols, UNIT_ROWS, &mut rand::rng(), BIG_CHANCE, MAX_BIG)),
            );
            for tile in old {
                for photo in tile.photo.into_iter().chain(tile.transition.map(|t| t.new)) {
                    if let Some(photo) = self.fill(photo, 0.0) {
                        self.queue.push(photo);
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::common::sim::Sim;
    use super::*;
    use rand::SeedableRng;

    #[test]
    fn pack_covers_every_unit_once() {
        let mut rng = rand::rngs::StdRng::seed_from_u64(3);
        for (cols, rows) in [(7, 4), (5, 4), (1, 1), (2, 2), (9, 4)] {
            for _ in 0..50 {
                let blocks = pack(cols, rows, &mut rng, 0.5, MAX_BIG);
                let mut hits = vec![0; cols * rows];
                for b in &blocks {
                    for r in b.row..b.row + b.size {
                        for c in b.col..b.col + b.size {
                            hits[r * cols + c] += 1;
                        }
                    }
                }
                assert!(hits.iter().all(|&h| h == 1), "{cols}×{rows}: {blocks:?}");
                assert!(blocks.iter().filter(|b| b.size == 2).count() <= MAX_BIG);
            }
        }
        // With no chance, all small.
        assert_eq!(pack(7, 4, &mut rng, 0.0, MAX_BIG).len(), 28);
    }

    #[test]
    fn columns_follow_the_screen() {
        assert_eq!(unit_cols(16.0 / 9.0), 7);
        assert_eq!(unit_cols(16.0 / 10.0), 6);
        assert_eq!(unit_cols(4.0 / 3.0), 5);
        assert_eq!(unit_cols(0.01), 1);
    }

    #[test]
    fn asks_for_one_photo_per_tile() {
        let style = ShiftingTiles::new(&StyleContext::new(Viewport::default(), 1.0));
        assert_eq!(style.photos_needed(0.0), style.tiles.len() + QUEUE);
        assert!(style.photo_spec().scale <= 0.5);
    }

    #[test]
    fn tiles_change_and_old_photos_are_released() {
        let mut sim = Sim::new(ID, Viewport::new(1536.0, 864.0, 1.25), 1.0);
        sim.run(10.0, 1.0 / 30.0);
        let tiles = sim.alive();
        sim.run(600.0, 1.0 / 20.0);
        assert_eq!(sim.empty_frames, 0);
        // One change every INTERVAL seconds on average.
        assert!(sim.delivered > tiles + 150, "{}", sim.delivered);
        assert!(sim.max_alive <= tiles + 2, "{} vs {tiles}", sim.max_alive);
    }
}
