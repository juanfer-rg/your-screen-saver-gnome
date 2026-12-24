//! Shifting Tiles: the screen is a mosaic of small and a few large tiles.
//! Every couple of seconds one tile changes to another photo (flipping over
//! in 3D, sliding, opening like a curtain, through a growing round window or
//! fading), and now and then a wave crosses the mosaic, changing every photo
//! and rearranging the tiles: large ones break up, small ones merge.

use anyhow::Result;
use gtk::{gdk, graphene, gsk};
use rand::{Rng, RngExt};

use super::common::{fade_in, PhotoQueue};
use super::{Easing, Fit, Photo, PhotoSpec, Scene, SceneItem, Style, StyleContext, Viewport};
use crate::saver::easing::progress;
use crate::saver::geometry::{fit_rect, inset_tile, panel_gap, Rect};
use crate::saver::scene::transform_around;
use crate::saver::scene::Layer;

pub const ID: &str = "shifting_tiles";

/// Rows of unit tiles; the columns follow the screen shape (square-ish).
const UNIT_ROWS: usize = 4;
/// Large tiles of a mosaic: at least `MIN_BIG`, and each of the others up
/// to `MAX_BIG` there with probability `BIG_CHANCE`.
const MIN_BIG: usize = 1;
const MAX_BIG: usize = 4;
const BIG_CHANCE: f64 = 0.6;
/// Large tiles are landscape or square, from 2×2 up to `MAX_WIDE` columns
/// by the whole height, and never as wide as the screen. One of them may
/// be huge (3 rows or more), with probability `HUGE_CHANCE`.
const MAX_WIDE: usize = 6;
const HUGE_CHANCE: f64 = 0.4;
/// Seconds between changes, and of a flip / slide (medium speed).
const INTERVAL: f64 = 2.4;
const FLIP: f64 = 1.3;
const SLIDE: f64 = 1.0;
const CURTAIN: f64 = 1.2;
const IRIS: f64 = 1.2;
const FADE: f64 = 1.4;
/// Photos kept ready for the next changes.
const QUEUE: usize = 2;
/// Seconds to the first wave and between waves; how long a wave takes to
/// cross the screen; how long before it the single changes stop, and when
/// photos start being gathered for it.
const FIRST_WAVE: f64 = 12.0;
const WAVE_EVERY: f64 = 20.0;
const WAVE_SPREAD: f64 = 3.2;
const WAVE_LEAD: f64 = 1.5;
const WAVE_PREPARE: f64 = 8.0;
/// Photos ready before a wave starts (the rest arrive while it runs).
const WAVE_QUEUE: usize = 8;
const FADE_IN: f64 = 0.8;
/// Size the photos are loaded at, relative to the screen.
const PHOTO_SCALE: f32 = 0.5;
/// A changing tile is picked among this many that changed longest ago.
const OLDEST: usize = 4;

const BACKGROUND: gdk::RGBA = gdk::RGBA::new(0.0, 0.0, 0.0, 1.0);
/// Black like the background: an empty cell shows nothing (OLED screens).
const PLACEHOLDER: gdk::RGBA = gdk::RGBA::BLACK;
/// Every other frame while a tile flips the background is this one, which
/// looks the same but makes GTK repaint the whole frame. When it repaints
/// only some areas, GSK cuts what is in perspective with black bands
/// (repainting just the cells of the flipping tiles is not enough).
const BACKGROUND_ALT: gdk::RGBA = gdk::RGBA::new(0.0, 0.0, 0.001, 1.0);
/// Whole frames still painted after the last flip ends.
const REPAINT_FRAMES: u8 = 3;

/// A tile of the mosaic, in grid units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Block {
    col: usize,
    row: usize,
    /// Columns and rows it spans.
    w: usize,
    h: usize,
}

/// Columns for a screen with aspect `aspect` (square-ish units).
fn unit_cols(aspect: f32) -> usize {
    ((UNIT_ROWS as f32 * aspect).round() as usize).max(1)
}

fn is_huge(_w: usize, h: usize) -> bool {
    h >= 3
}

/// Whether a tile is large enough to want a photo loaded at full size.
fn wants_full_size(b: &Block) -> bool {
    is_huge(b.w, b.h) || b.w >= 4
}

/// A random large shape for a `cols` × `rows` grid, huge or not (`None`
/// if none fits). Landscape shapes come up twice as often as square ones.
fn big_shape<R: Rng + ?Sized>(
    cols: usize,
    rows: usize,
    huge: bool,
    rng: &mut R,
) -> Option<(usize, usize)> {
    let mut shapes = Vec::new();
    for h in 2..=rows {
        for w in h..=MAX_WIDE.min(cols.saturating_sub(1)) {
            if is_huge(w, h) == huge {
                shapes.push(((w, h), if w > h { 2 } else { 1 }));
            }
        }
    }
    let total: u32 = shapes.iter().map(|s| s.1).sum();
    if total == 0 {
        return None;
    }
    let mut pick = rng.random_range(0..total);
    for (shape, weight) in shapes {
        if pick < weight {
            return Some(shape);
        }
        pick -= weight;
    }
    None
}

/// Covers a `cols` × `rows` grid with 1×1 blocks and up to `max_big` large
/// ones (see `big_shape`) at random free spots: the first `min_big` always
/// (where they fit), the others each with probability `chance`. The first
/// one is huge with probability `huge`. Every unit belongs to exactly one
/// block.
fn pack<R: Rng + ?Sized>(
    cols: usize,
    rows: usize,
    rng: &mut R,
    min_big: usize,
    chance: f64,
    max_big: usize,
    huge: f64,
) -> Vec<Block> {
    let mut used = vec![false; cols * rows];
    let mut blocks = Vec::new();
    for i in 0..max_big {
        if i >= min_big && !rng.random_bool(chance) {
            continue;
        }
        let want_huge = i == 0 && rng.random_bool(huge);
        let Some((w, h)) =
            big_shape(cols, rows, want_huge, rng).or_else(|| big_shape(cols, rows, false, rng))
        else {
            break;
        };
        for _ in 0..20 {
            let (col, row) = (
                rng.random_range(0..=cols - w),
                rng.random_range(0..=rows - h),
            );
            let free = (row..row + h).all(|r| (col..col + w).all(|c| !used[r * cols + c]));
            if free {
                for r in row..row + h {
                    for c in col..col + w {
                        used[r * cols + c] = true;
                    }
                }
                blocks.push(Block { col, row, w, h });
                break;
            }
        }
    }
    for row in 0..rows {
        for col in 0..cols {
            if !used[row * cols + col] {
                blocks.push(Block {
                    col,
                    row,
                    w: 1,
                    h: 1,
                });
            }
        }
    }
    blocks.sort_by_key(|b| (b.row, b.col));
    blocks
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    /// Turns around the vertical (`horizontal = true`) or horizontal axis.
    Flip { horizontal: bool, dir: f32 },
    /// The new photo comes from `side` (unit vector) and pushes the old one.
    Slide { side: (f32, f32) },
    /// The old photo opens in two halves (`open`), or the new one closes in
    /// two halves over it; side by side when `horizontal`, else stacked.
    Curtain { horizontal: bool, open: bool },
    /// The new photo grows from the centre in a rounded window.
    Iris,
    /// The new photo fades in while settling from a slight zoom.
    Fade,
}

impl Kind {
    fn duration(self) -> f64 {
        match self {
            Kind::Flip { .. } => FLIP,
            Kind::Slide { .. } => SLIDE,
            Kind::Curtain { .. } => CURTAIN,
            Kind::Iris => IRIS,
            Kind::Fade => FADE,
        }
    }
}

/// The transition shared by every tile of a wave, before it is oriented
/// along the way the wave travels through each tile.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Family {
    Flip,
    Slide,
    Curtain { open: bool },
    Iris,
    Fade,
}

impl Family {
    fn random<R: Rng + ?Sized>(rng: &mut R) -> Self {
        match rng.random_range(0..100) {
            0..40 => Family::Flip,
            40..60 => Family::Slide,
            60..75 => Family::Curtain {
                open: rng.random_bool(0.5),
            },
            75..90 => Family::Iris,
            _ => Family::Fade,
        }
    }

    /// The kind for a tile the wave crosses going `travel` (screen units).
    fn orient(self, travel: (f32, f32)) -> Kind {
        let horizontal = travel.0.abs() >= travel.1.abs();
        let along = if horizontal { travel.0 } else { travel.1 };
        let sign = if along < 0.0 { -1.0 } else { 1.0 };
        match self {
            Family::Flip => Kind::Flip {
                horizontal,
                dir: sign,
            },
            // The new photo comes from behind and moves with the wave.
            Family::Slide => Kind::Slide {
                side: if horizontal {
                    (-sign, 0.0)
                } else {
                    (0.0, -sign)
                },
            },
            Family::Curtain { open } => Kind::Curtain { horizontal, open },
            Family::Iris => Kind::Iris,
            Family::Fade => Kind::Fade,
        }
    }
}

/// How a wave crosses the mosaic.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Pattern {
    /// From a corner (`0` or `1` in each axis) to the opposite one.
    Diagonal { corner: (f32, f32) },
    /// Outwards from a point (normalized screen coordinates).
    Radial { from: (f32, f32) },
    /// Row by row (`down`) or column by column (`right`), the sign giving
    /// the direction.
    Sweep { vertical: bool, forward: bool },
}

impl Pattern {
    fn random<R: Rng + ?Sized>(rng: &mut R) -> Self {
        let pick = |rng: &mut R| if rng.random_bool(0.5) { 1.0 } else { 0.0 };
        match rng.random_range(0..3) {
            0 => Pattern::Diagonal {
                corner: (pick(rng), pick(rng)),
            },
            1 => Pattern::Radial {
                from: if rng.random_bool(0.5) {
                    (0.5, 0.5)
                } else {
                    (rng.random_range(0.15..0.85), rng.random_range(0.2..0.8))
                },
            },
            _ => Pattern::Sweep {
                vertical: rng.random_bool(0.5),
                forward: rng.random_bool(0.5),
            },
        }
    }

    /// Distance along the wave of the point `at` (normalized screen
    /// coordinates, `aspect` = width / height), and the way it travels there.
    fn reach(self, at: (f32, f32), aspect: f32) -> (f32, (f32, f32)) {
        match self {
            Pattern::Diagonal { corner } => {
                let dx = (at.0 - corner.0) * aspect;
                let dy = at.1 - corner.1;
                let travel = (
                    if corner.0 < 0.5 { 1.0 } else { -1.0 },
                    if corner.1 < 0.5 { 1.0 } else { -1.0 },
                );
                // Slightly favour one axis so the tiles of a diagonal agree.
                (dx.abs() + dy.abs(), (travel.0 * 1.01, travel.1))
            }
            Pattern::Radial { from } => {
                let d = ((at.0 - from.0) * aspect, at.1 - from.1);
                ((d.0 * d.0 + d.1 * d.1).sqrt(), d)
            }
            Pattern::Sweep { vertical, forward } => {
                let sign = if forward { 1.0 } else { -1.0 };
                if vertical {
                    let y = if forward { at.1 } else { 1.0 - at.1 };
                    (y, (0.0, sign))
                } else {
                    let x = if forward { at.0 } else { 1.0 - at.0 };
                    (x * aspect, (sign, 0.0))
                }
            }
        }
    }
}

/// A photo as it sits in a tile (`rect`, the tile's box), seen through
/// another tile while a wave rearranges the mosaic.
#[derive(Debug, Clone)]
struct Piece {
    photo: Photo,
    rect: Rect,
}

#[derive(Debug)]
struct Transition {
    kind: Kind,
    start: f64,
    duration: f64,
    /// What the tile showed: its photo, or the pieces of the old mosaic
    /// under it.
    old: Vec<Piece>,
    new: Photo,
}

/// A tile waiting for its turn in the current wave.
#[derive(Debug)]
struct Due {
    at: f64,
    kind: Kind,
    /// The sharpest photo of the wave, kept for a large tile.
    photo: Option<Photo>,
}

#[derive(Debug)]
struct Tile {
    block: Block,
    photo: Option<Photo>,
    shown: f64,
    changed: f64,
    transition: Option<Transition>,
    /// Waiting for its turn in a wave that rearranged the mosaic: what the
    /// old tiles show inside this one (it has no photo of its own yet).
    old: Vec<Piece>,
    wave: Option<Due>,
}

pub struct ShiftingTiles {
    viewport: Viewport,
    speed: f64,
    cols: usize,
    tiles: Vec<Tile>,
    queue: PhotoQueue,
    next_change: f64,
    next_wave: f64,
    /// The mosaic the next wave builds.
    next_blocks: Vec<Block>,
    /// Photos are being gathered for a wave with a huge tile: they are
    /// loaded at full screen size.
    loading_large: bool,
    /// Frames left to paint whole, and which background is next (see
    /// [`BACKGROUND_ALT`]).
    repaint: u8,
    odd_frame: bool,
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
            old: Vec::new(),
            wave: None,
        })
        .collect()
}

/// A random transition for a single change.
fn random_kind<R: Rng + ?Sized>(rng: &mut R) -> Kind {
    let sign = if rng.random_bool(0.5) { 1.0 } else { -1.0 };
    let travel = if rng.random_bool(0.5) {
        (sign, 0.0)
    } else {
        (0.0, sign)
    };
    let family = match rng.random_range(0..100) {
        0..35 => Family::Flip,
        35..55 => Family::Slide,
        55..70 => Family::Curtain {
            open: rng.random_bool(0.5),
        },
        70..85 => Family::Iris,
        _ => Family::Fade,
    };
    family.orient(travel)
}

/// The part of `a` inside `b` (empty if they do not meet).
fn intersect(a: Rect, b: Rect) -> Rect {
    let x = a.x.max(b.x);
    let y = a.y.max(b.y);
    Rect::new(
        x,
        y,
        (a.right().min(b.right()) - x).max(0.0),
        (a.bottom().min(b.bottom()) - y).max(0.0),
    )
}

/// Too small to draw.
fn no_area(rect: Rect) -> bool {
    rect.width < 0.5 || rect.height < 0.5
}

/// The rectangle `t` of the way from `a` to `b`.
fn between(a: Rect, b: Rect, t: f32) -> Rect {
    let mix = |a: f32, b: f32| a + (b - a) * t;
    Rect::new(
        mix(a.x, b.x),
        mix(a.y, b.y),
        mix(a.width, b.width),
        mix(a.height, b.height),
    )
}

/// `rect` scaled by `k` around its centre.
fn scaled(rect: Rect, k: f32) -> Rect {
    let (cx, cy) = rect.center();
    let (w, h) = (rect.width * k, rect.height * k);
    Rect::new(cx - w / 2.0, cy - h / 2.0, w, h)
}

impl ShiftingTiles {
    fn new(ctx: &StyleContext) -> Self {
        let vp = ctx.viewport;
        let cols = unit_cols(vp.width / vp.height.max(1.0));
        let blocks = pack(
            cols,
            UNIT_ROWS,
            &mut rand::rng(),
            MIN_BIG,
            BIG_CHANCE,
            MAX_BIG,
            0.0,
        );
        Self {
            viewport: vp,
            speed: ctx.speed,
            cols,
            tiles: tiles_for(blocks),
            queue: PhotoQueue::new(WAVE_QUEUE),
            // Monitors start changing at different moments.
            next_change: INTERVAL / ctx.speed * (1.0 + ctx.phase),
            next_wave: FIRST_WAVE / ctx.speed * (1.0 + 0.5 * ctx.phase),
            next_blocks: Vec::new(),
            loading_large: false,
            repaint: 0,
            odd_frame: false,
        }
        .planned()
    }

    fn planned(mut self) -> Self {
        self.plan();
        self
    }

    /// Picks the mosaic of the next wave, different from the current one.
    fn plan(&mut self) {
        let mut rng = rand::rng();
        let current: Vec<Block> = self.tiles.iter().map(|t| t.block).collect();
        for _ in 0..8 {
            self.next_blocks = pack(
                self.cols,
                UNIT_ROWS,
                &mut rng,
                MIN_BIG,
                BIG_CHANCE,
                MAX_BIG,
                HUGE_CHANCE,
            );
            if self.next_blocks != current {
                break;
            }
        }
    }

    fn empty_tiles(&self) -> usize {
        self.tiles.iter().filter(|t| Self::is_empty(t)).count()
    }

    fn is_empty(tile: &Tile) -> bool {
        tile.photo.is_none() && tile.old.is_empty() && tile.transition.is_none()
    }

    /// Tiles of the current wave that have not started changing.
    fn wave_pending(&self) -> usize {
        self.tiles.iter().filter(|t| t.wave.is_some()).count()
    }

    /// Photos to keep ready: a few, or more when a wave is coming.
    fn queue_target(&self, now: f64) -> usize {
        let pending = self.wave_pending();
        if pending > 0 {
            (pending + QUEUE).min(WAVE_QUEUE)
        } else if now >= self.next_wave - WAVE_PREPARE / self.speed {
            WAVE_QUEUE.min(self.tiles.len())
        } else {
            QUEUE
        }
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
            .filter(|&i| Self::is_empty(&self.tiles[i]))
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

    /// Starts changing tile `index` to the next queued photo; false if
    /// there is none.
    fn start(&mut self, index: usize, kind: Kind, reserved: Option<Photo>, now: f64) -> bool {
        let Some(new) =
            reserved.or_else(|| self.queue.pop_unlike(|p| Self::on_screen(&self.tiles, p)))
        else {
            return false;
        };
        let rect = self.tile_rect(self.tiles[index].block);
        let tile = &mut self.tiles[index];
        let old = match tile.photo.take() {
            Some(photo) => vec![Piece { photo, rect }],
            None => std::mem::take(&mut tile.old),
        };
        tile.transition = Some(Transition {
            kind,
            start: now,
            duration: kind.duration() / self.speed,
            old,
            new,
        });
        true
    }

    /// Rearranges the mosaic and schedules every new tile in a wave
    /// crossing it; until its turn, each one shows the old tiles under it.
    fn launch_wave(&mut self, now: f64) {
        let mut rng = rand::rng();
        let pieces: Vec<Piece> = self
            .tiles
            .iter()
            .filter_map(|t| {
                t.photo.clone().map(|photo| Piece {
                    photo,
                    rect: self.tile_rect(t.block),
                })
            })
            .collect();
        self.tiles = tiles_for(std::mem::take(&mut self.next_blocks));
        let pattern = Pattern::random(&mut rng);
        let family = Family::random(&mut rng);
        let vp = self.viewport;
        let aspect = vp.width / vp.height.max(1.0);
        let reach: Vec<(f32, (f32, f32))> = self
            .tiles
            .iter()
            .map(|t| {
                let (cx, cy) = self.cell_rect(t.block).center();
                pattern.reach((cx / vp.width.max(1.0), cy / vp.height.max(1.0)), aspect)
            })
            .collect();
        let near = reach.iter().map(|r| r.0).fold(f32::INFINITY, f32::min);
        let far = reach.iter().map(|r| r.0).fold(0.0, f32::max);
        let span = (far - near).max(1e-3);
        let spread = WAVE_SPREAD / self.speed;
        let cells: Vec<Rect> = self.tiles.iter().map(|t| self.cell_rect(t.block)).collect();
        for ((tile, (d, travel)), cell) in self.tiles.iter_mut().zip(reach).zip(cells) {
            tile.old = pieces
                .iter()
                .filter(|p| !no_area(intersect(p.rect, cell)))
                .cloned()
                .collect();
            tile.shown = now;
            tile.changed = now;
            tile.wave = Some(Due {
                at: now + f64::from((d - near) / span) * spread,
                kind: family.orient(travel),
                photo: None,
            });
        }
        // The sharpest photos go to the largest tiles.
        let mut large: Vec<usize> = (0..self.tiles.len())
            .filter(|&i| wants_full_size(&self.tiles[i].block))
            .collect();
        large.sort_by_key(|&i| std::cmp::Reverse(self.tiles[i].block.w * self.tiles[i].block.h));
        for i in large {
            if let Some(due) = &mut self.tiles[i].wave {
                due.photo = self.queue.pop_largest();
            }
        }
        self.plan();
    }

    fn update(&mut self, now: f64) {
        // Gathering photos for a wave with a very large tile, until one
        // sharp photo for each is ready.
        let large = self
            .next_blocks
            .iter()
            .filter(|b| wants_full_size(b))
            .count();
        let (w, h) = self.viewport.device_size();
        let full = 0.6 * w as f32 * h as f32;
        let ready = self
            .queue
            .iter()
            .filter(|p| p.width() * p.height() >= full)
            .count();
        self.loading_large = ready < large
            && self.wave_pending() == 0
            && now >= self.next_wave - WAVE_PREPARE / self.speed;
        for tile in &mut self.tiles {
            if let Some(tr) = &tile.transition {
                if now >= tr.start + tr.duration {
                    let tr = tile.transition.take().expect("checked");
                    tile.photo = Some(tr.new);
                    tile.changed = now;
                }
            }
        }
        // The wave under way: each tile changes when its turn comes (or as
        // soon as a photo arrives, if the loader is behind).
        if self.wave_pending() > 0 {
            for index in 0..self.tiles.len() {
                let tile = &self.tiles[index];
                let Some(due) = &tile.wave else { continue };
                if due.at > now || tile.transition.is_some() {
                    continue;
                }
                let due = self.tiles[index].wave.take().expect("checked");
                if !self.start(index, due.kind, due.photo, now) {
                    self.tiles[index].wave = Some(Due { photo: None, ..due });
                    break;
                }
            }
            if self.wave_pending() == 0 {
                let mut rng = rand::rng();
                self.next_wave = now + WAVE_EVERY / self.speed * rng.random_range(0.8..1.25);
                self.next_change = now + INTERVAL / self.speed * rng.random_range(1.0..1.5);
            }
            return;
        }
        if self.empty_tiles() > 0 {
            return;
        }
        // A wave is due once enough photos are ready and the single changes
        // have settled, so it reads as one movement.
        if now >= self.next_wave {
            let settled = self.tiles.iter().all(|t| t.transition.is_none());
            if settled && self.queue.len() >= WAVE_QUEUE.min(self.tiles.len()) {
                self.launch_wave(now);
            }
            return;
        }
        if now < self.next_change
            || self.queue.is_empty()
            || now >= self.next_wave - WAVE_LEAD / self.speed
        {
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
        if self.start(index, random_kind(&mut rng), None, now) {
            self.next_change = now + INTERVAL / self.speed * rng.random_range(0.7..1.3);
        }
    }

    /// The grid cells of `block`, gaps included. Its edges are on whole
    /// device pixels: two photos meeting inside a pixel let the black
    /// background through as a thin line.
    fn cell_rect(&self, block: Block) -> Rect {
        let vp = self.viewport;
        let scale = vp.scale.max(0.1) as f32;
        let x = |col: usize| (col as f32 * vp.width / self.cols as f32 * scale).round() / scale;
        let y = |row: usize| (row as f32 * vp.height / UNIT_ROWS as f32 * scale).round() / scale;
        let (left, top) = (x(block.col), y(block.row));
        Rect::new(
            left,
            top,
            x(block.col + block.w) - left,
            y(block.row + block.h) - top,
        )
    }

    /// Where `block`'s photo goes, leaving gaps to its neighbours.
    fn tile_rect(&self, block: Block) -> Rect {
        let vp = self.viewport;
        inset_tile(self.cell_rect(block), vp.rect(), panel_gap(vp.height) * 1.5)
    }

    /// `photo` covering `tile`, moved by `offset`, zoomed by `zoom` around
    /// the tile's centre and drawn only inside `clip`.
    fn photo_in(photo: &Photo, tile: Rect, offset: (f32, f32), zoom: f32, clip: Rect) -> SceneItem {
        let r = scaled(
            fit_rect(photo.width(), photo.height(), tile, Fit::Cover),
            zoom,
        );
        SceneItem::texture(
            &photo.texture,
            Rect::new(r.x + offset.0, r.y + offset.1, r.width, r.height),
        )
        .clip(clip)
        .filter(gsk::ScalingFilter::Trilinear)
    }

    fn photo_item(photo: &Photo, tile: Rect, offset: (f32, f32)) -> SceneItem {
        Self::photo_in(photo, tile, offset, 1.0, tile)
    }

    fn shade(rect: Rect, alpha: f32) -> SceneItem {
        SceneItem::color(gdk::RGBA::new(0.0, 0.0, 0.0, alpha), rect)
    }

    /// The `pieces` (each covering its own box) as seen in `tile`: only
    /// their part inside `region`, moved by `offset` and kept inside `tile`.
    fn picture<'a>(
        pieces: &'a [Piece],
        tile: Rect,
        region: Rect,
        offset: (f32, f32),
    ) -> impl Iterator<Item = SceneItem> + 'a {
        pieces.iter().filter_map(move |p| {
            let part = intersect(intersect(p.rect, tile), region);
            let moved = Rect::new(
                part.x + offset.0,
                part.y + offset.1,
                part.width,
                part.height,
            );
            let clip = intersect(moved, tile);
            (!no_area(clip)).then(|| Self::photo_in(&p.photo, p.rect, offset, 1.0, clip))
        })
    }

    /// Half of `rect` (`first` = left / top; side by side if `horizontal`)
    /// and the offset that moves it `shift` of its size away from the other.
    fn half(rect: Rect, horizontal: bool, first: bool, shift: f32) -> (Rect, (f32, f32)) {
        let sign = if first { -1.0 } else { 1.0 };
        if horizontal {
            let w = rect.width / 2.0;
            let x = if first { rect.x } else { rect.x + w };
            (
                Rect::new(x, rect.y, w, rect.height),
                (sign * shift * w, 0.0),
            )
        } else {
            let h = rect.height / 2.0;
            let y = if first { rect.y } else { rect.y + h };
            (Rect::new(rect.x, y, rect.width, h), (0.0, sign * shift * h))
        }
    }

    /// Draws the photos waiting for their turn invisibly, so GSK keeps
    /// them (and their mipmaps) on the GPU instead of uploading them on the
    /// frame they appear, which stutters.
    fn keep_warm(&self, layer: &mut Layer) {
        let pixel = Rect::from_size(1.0, 1.0);
        let reserved = self
            .tiles
            .iter()
            .filter_map(|t| t.wave.as_ref()?.photo.as_ref());
        for photo in self.queue.iter().chain(reserved) {
            layer.push(SceneItem::texture(&photo.texture, pixel).opacity(0.01));
        }
    }

    fn draw(&self, now: f64, scene: &mut Scene) {
        let layer = scene.push_layer(1.0, None);
        self.keep_warm(layer);
        for tile in &self.tiles {
            let rect = self.tile_rect(tile.block);
            if let Some(tr) = &tile.transition {
                Self::draw_transition(layer, tr, rect, self.cell_rect(tile.block), now);
                continue;
            }
            if let Some(photo) = &tile.photo {
                let opacity = fade_in(now, tile.shown, FADE_IN);
                if opacity < 1.0 {
                    layer.push(SceneItem::color(PLACEHOLDER, rect));
                }
                layer.push(Self::photo_item(photo, rect, (0.0, 0.0)).opacity(opacity));
                continue;
            }
            if tile.old.is_empty() {
                layer.push(SceneItem::color(PLACEHOLDER, rect));
                continue;
            }
            // The old mosaic, untouched until this tile's turn (gaps of the
            // new one included).
            let cell = self.cell_rect(tile.block);
            for item in Self::picture(&tile.old, cell, cell, (0.0, 0.0)) {
                layer.push(item);
            }
        }
    }

    /// Draws a tile changing in its box `rect`; `cell` is the same with the
    /// gaps around it. The old picture starts filling the cell, as it was
    /// before the tile's turn, so the gaps do not cut it all of a sudden.
    fn draw_transition(layer: &mut Layer, tr: &Transition, rect: Rect, cell: Rect, now: f64) {
        let new = [Piece {
            photo: tr.new.clone(),
            rect,
        }];
        let p = progress(now, tr.start, tr.duration);
        // The box of the old picture closes to the tile's as it goes away.
        let old_box = between(cell, rect, Easing::InOutCubic.apply(p) as f32);
        let still = |pieces| Self::picture(pieces, old_box, old_box, (0.0, 0.0));
        match tr.kind {
            Kind::Flip { horizontal, dir } => {
                let angle = 180.0 * Easing::InOutSine.apply(p) as f32 * dir;
                let (shown, face, angle): (&[Piece], Rect, f32) = if angle.abs() <= 90.0 {
                    (&tr.old, cell, angle)
                } else {
                    (&new, rect, angle - 180.0 * dir)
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
                // Darker while edge-on, as if lit from the front: see-through
                // over the black background, with no second item to draw.
                let light = 1.0 - 0.5 * angle.to_radians().sin().abs();
                for item in Self::picture(shown, face, face, (0.0, 0.0)) {
                    layer.push(item.opacity(light).transform(transform.clone()));
                }
            }
            Kind::Slide { side } => {
                let e = Easing::InOutCubic.apply(p) as f32;
                let (w, h) = (rect.width, rect.height);
                let old = (-side.0 * e * w, -side.1 * e * h);
                for item in Self::picture(&tr.old, old_box, old_box, old) {
                    layer.push(item);
                }
                let offset = (side.0 * (1.0 - e) * w, side.1 * (1.0 - e) * h);
                layer.push(Self::photo_item(&tr.new, rect, offset));
            }
            Kind::Curtain { horizontal, open } => {
                let e = Easing::InOutCubic.apply(p) as f32;
                let (under, over, shift): (&[Piece], &[Piece], f32) = if open {
                    // The new photo waits behind, a bit close and dim.
                    let zoom = 1.06 - 0.06 * e;
                    layer.push(Self::photo_in(&tr.new, rect, (0.0, 0.0), zoom, rect));
                    layer.push(Self::shade(rect, 0.45 * (1.0 - e)));
                    (&[], &tr.old, e)
                } else {
                    (&tr.old, &new, 1.0 - e)
                };
                for item in still(under) {
                    layer.push(item);
                }
                if !open {
                    layer.push(Self::shade(old_box, 0.45 * e));
                }
                for first in [true, false] {
                    let tile = if open { old_box } else { rect };
                    let (region, offset) = Self::half(tile, horizontal, first, shift);
                    for item in Self::picture(over, tile, region, offset) {
                        layer.push(item);
                    }
                }
            }
            Kind::Iris => {
                let e = Easing::InOutCubic.apply(p) as f32;
                for item in still(&tr.old) {
                    layer.push(item);
                }
                layer.push(Self::shade(old_box, 0.4 * e));
                // A round window that opens into the whole tile.
                let window = scaled(rect, e);
                let radius = window.width.min(window.height) / 2.0 * (1.0 - e).powf(0.7);
                layer.push(
                    Self::photo_in(&tr.new, rect, (0.0, 0.0), 1.0 + 0.25 * (1.0 - e), window)
                        .corner_radius(radius),
                );
            }
            Kind::Fade => {
                let e = Easing::InOutSine.apply(p) as f32;
                for item in still(&tr.old) {
                    layer.push(item);
                }
                layer.push(
                    Self::photo_in(&tr.new, rect, (0.0, 0.0), 1.1 - 0.1 * e, rect).opacity(e),
                );
            }
        }
    }
}

impl Style for ShiftingTiles {
    fn id(&self) -> &'static str {
        ID
    }

    fn photo_spec(&self) -> PhotoSpec {
        // Sharp enough for the usual large tiles; small ones scale down.
        // The photos gathered for a wave with a very large tile are loaded
        // at full size.
        PhotoSpec {
            fit: Fit::Cover,
            scale: if self.loading_large { 1.0 } else { PHOTO_SCALE },
        }
    }

    fn photos_needed(&self, now: f64) -> usize {
        (self.empty_tiles() + self.queue_target(now)).saturating_sub(self.queue.len())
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
        let flipping = self.tiles.iter().any(|t| {
            t.transition
                .as_ref()
                .is_some_and(|tr| matches!(tr.kind, Kind::Flip { .. }))
        });
        self.repaint = if flipping {
            REPAINT_FRAMES
        } else {
            self.repaint.saturating_sub(1)
        };
        self.odd_frame = self.repaint > 0 && !self.odd_frame;
        scene.background = if self.odd_frame {
            BACKGROUND_ALT
        } else {
            BACKGROUND
        };
        self.draw(now, scene);
        Ok(())
    }

    fn resize(&mut self, viewport: Viewport) -> Result<()> {
        self.viewport = viewport;
        let cols = unit_cols(viewport.width / viewport.height.max(1.0));
        if cols != self.cols {
            // A different shape: a new mosaic with the same photos.
            self.cols = cols;
            let blocks = pack(
                cols,
                UNIT_ROWS,
                &mut rand::rng(),
                MIN_BIG,
                BIG_CHANCE,
                MAX_BIG,
                0.0,
            );
            let old = std::mem::replace(&mut self.tiles, tiles_for(blocks));
            // A wave under way is dropped with the old tiles.
            for tile in old {
                let reserved = tile.wave.and_then(|d| d.photo);
                let photos = tile.photo.into_iter().chain(tile.transition.map(|t| t.new));
                for photo in photos.chain(reserved) {
                    if let Some(photo) = self.fill(photo, 0.0) {
                        self.queue.push(photo);
                    }
                }
            }
            self.plan();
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
            for i in 0..100 {
                let huge = (i % 2) as f64;
                let blocks = pack(cols, rows, &mut rng, MIN_BIG, 0.5, MAX_BIG, huge);
                let mut hits = vec![0; cols * rows];
                for b in &blocks {
                    for r in b.row..b.row + b.h {
                        for c in b.col..b.col + b.w {
                            hits[r * cols + c] += 1;
                        }
                    }
                }
                assert!(hits.iter().all(|&h| h == 1), "{cols}×{rows}: {blocks:?}");
                let big = blocks.iter().filter(|b| b.w * b.h > 1).count();
                assert!(big <= MAX_BIG);
                assert!(blocks.iter().filter(|b| is_huge(b.w, b.h)).count() <= 1);
                // Landscape or square, never the whole width.
                assert!(blocks
                    .iter()
                    .all(|b| b.w >= b.h && (b.w == 1 || b.w < cols)));
                assert!(blocks.iter().all(|b| b.w <= MAX_WIDE));
                if cols >= 3 && rows >= 2 {
                    assert!(big >= MIN_BIG, "{cols}×{rows}: {blocks:?}");
                }
                if cols >= 4 && rows >= 3 {
                    let has_huge = blocks.iter().any(|b| is_huge(b.w, b.h));
                    assert_eq!(has_huge, huge > 0.5, "{cols}×{rows}: {blocks:?}");
                }
            }
        }
        // With no chance, all small.
        assert_eq!(pack(7, 4, &mut rng, 0, 0.0, MAX_BIG, 0.0).len(), 28);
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
        let units = unit_cols(1536.0 / 864.0) * UNIT_ROWS;
        sim.run(600.0, 1.0 / 20.0);
        assert_eq!(sim.empty_frames, 0);
        // Single changes plus a whole mosaic every wave.
        assert!(sim.delivered > 400, "{}", sim.delivered);
        // During a wave: the old mosaic, the new one and the photos ready.
        assert!(
            sim.max_alive <= 2 * units + WAVE_QUEUE,
            "{} vs {units} units",
            sim.max_alive
        );
        // Between waves only the mosaic and a couple of spare photos remain.
        let mut settled = None;
        for _ in 0..600 {
            sim.run(0.05, 0.05);
            if sim.alive() <= units + QUEUE {
                settled = Some(sim.alive());
                break;
            }
        }
        assert!(settled.is_some(), "{} alive", sim.alive());
    }

    #[test]
    fn waves_change_every_tile_and_the_layout() {
        let ctx = StyleContext::new(Viewport::new(1536.0, 864.0, 1.0), 1.0);
        let mut style = ShiftingTiles::new(&ctx);
        let mut scene = Scene::new();
        let mut next = 0;
        let mut now = 0.0;
        let mut layouts = Vec::new();
        let mut waves = 0;
        let mut in_wave = false;
        while now < 200.0 {
            for _ in 0..style.photos_needed(now) {
                style
                    .on_photo(super::super::common::sim::photo(next), now)
                    .unwrap();
                next += 1;
            }
            style.advance(now, &mut scene).unwrap();
            let pending = style.wave_pending() > 0;
            if pending && !in_wave {
                waves += 1;
                layouts.push(style.tiles.iter().map(|t| t.block).collect::<Vec<_>>());
                // Until its turn, every new tile shows the old mosaic.
                assert!(style
                    .tiles
                    .iter()
                    .all(|t| t.photo.is_none() && (t.transition.is_some() || !t.old.is_empty())));
            }
            in_wave = pending;
            now += 1.0 / 30.0;
        }
        // One about every WAVE_EVERY seconds.
        assert!(waves >= 7, "{waves} waves");
        assert!(layouts.windows(2).filter(|w| w[0] != w[1]).count() >= waves - 2);
        assert!(scene.item_count() >= style.tiles.len());
    }

    #[test]
    fn whole_frames_are_painted_while_a_tile_flips() {
        let mut sim = Sim::new(ID, Viewport::new(1536.0, 864.0, 1.25), 1.0);
        let turned = |i: &SceneItem| i.transform.is_some();
        let (mut last, mut flips) = (BACKGROUND, 0);
        for _ in 0..60 * 120 {
            sim.run(1.0 / 60.0, 1.0 / 60.0);
            let bg = sim.scene.background;
            if sim.scene.layers.iter().flat_map(|l| &l.items).any(turned) {
                flips += 1;
                assert_ne!(bg, last);
            }
            last = bg;
        }
        assert!(flips > 0);
        // The same black on screen.
        assert!(BACKGROUND_ALT.blue() * 255.0 < 0.5);
    }

    #[test]
    fn cells_meet_on_whole_device_pixels() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let vp = Viewport::new(1536.0, 864.0, scale);
            let style = ShiftingTiles::new(&StyleContext::new(vp, 1.0));
            let cell = |col, row| {
                style.cell_rect(Block {
                    col,
                    row,
                    w: 1,
                    h: 1,
                })
            };
            for col in 0..style.cols {
                let c = cell(col, 1);
                for edge in [c.x, c.right(), c.y, c.bottom()] {
                    let px = edge * scale as f32;
                    assert!((px - px.round()).abs() < 0.01, "{px} at {scale}");
                }
                if col > 0 {
                    assert!((cell(col - 1, 1).right() - c.x).abs() < 0.001);
                }
            }
            assert!((cell(style.cols - 1, 0).right() - vp.width).abs() < 0.001);
        }
    }
}
