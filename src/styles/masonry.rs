//! Masonry (a Pinterest-like board): columns of photos with rounded corners
//! and soft shadows, each at its own shape (no cropping beyond extreme
//! panoramas or tall strips), scrolling up together. Photos that leave the
//! top are released and new ones join the shortest column at the bottom.
//! Each photo slides a little inside its tile as it goes up (a slight
//! parallax).
//!
//! Every few seconds a photo gets room for two, three or four columns (a
//! different width each time). Some arrive as an ordinary one-column photo
//! and, on screen, grow to the whole width, pushing the photos beside and
//! under them down; others arrive wide and shrink back to one column, and
//! the photos under them move up into the room left. The line the wide
//! photo starts on is made even below the screen: the last photos of the
//! columns it covers, still out of sight, are made a little taller or
//! shorter.
//!
//! While a wide photo grows or shrinks, the photos below it in its columns
//! are drawn shifted; once it is done the shift is applied to them for
//! good. Wide photos that share a column never resize at the same time.

use std::collections::VecDeque;

use anyhow::Result;
use gtk::{gdk, gsk};
use rand::seq::{IndexedRandom, SliceRandom};
use rand::RngExt;

use super::common::{fade_in, PhotoQueue};
use super::{
    Easing, Fit, Photo, PhotoSpec, Scene, SceneItem, Shadow, Style, StyleContext, Viewport,
};
use crate::saver::geometry::{fit_rect, Rect};
use crate::saver::scene::Layer;

pub const ID: &str = "masonry";

/// Target column width, as a fraction of the screen height.
const COLUMN: f32 = 0.34;
/// Space between photos and corner radius, as fractions of the height.
const GAP: f32 = 0.014;
const RADIUS: f32 = 0.018;
/// Photo shapes (width / height) are kept within this range.
const ASPECT: (f32, f32) = (0.55, 2.0);
/// Shapes a photo below the screen may be cut to, to line up the columns
/// under a wide photo.
const ADJUST: (f32, f32) = (0.6, 2.4);
/// Shapes of photos that span several columns.
const SPAN_ASPECT: (f32, f32) = (1.2, 2.6);
/// Wide photos are at most this tall (fraction of the screen height).
const SPAN_HEIGHT: f64 = 0.7;
/// How much likelier a wide photo is to go where it does not touch the
/// sides of the screen, and how long (seconds, medium speed) one meant
/// for there waits for room before going anywhere.
const INSIDE_WEIGHT: f64 = 4.0;
const SPAN_INSIDE_WAIT: f64 = 6.0;
/// How many columns a wide photo may span.
const SPANS: [usize; 3] = [2, 3, 4];
/// Seconds between wide photos (random, at medium speed), how long to wait
/// for one that is sharp enough, and for a place to put it.
const SPAN_EVERY: (f64, f64) = (0.5, 3.5);
const SPAN_WAIT: f64 = 8.0;
const SPAN_PLACE_WAIT: f64 = 45.0;
/// After this long without room for it, a wide photo may span fewer
/// columns (only a few times in a row, to leave room for the widest).
const SPAN_NARROWER: f64 = 4.0;
const NARROWED_IN_A_ROW: usize = 1;
/// At most this many wide photos wait to grow or shrink.
const SPANS_UNSETTLED: usize = 3;
/// Seconds a wide photo takes to grow or shrink, and where on the screen
/// (its top, as a fraction of the height) it starts: anywhere from just
/// after it comes in to just before it goes out at the top.
const RESIZE_TIME: f64 = 1.6;
/// Growing, it is full height at this point of the resize, and spreads
/// across from `ACROSS` to the end; the photos beside it are pushed down
/// (over `ROOM`) just before it reaches their column, so it never covers
/// them. Shrinking is the same played backwards.
const TALL: f64 = 0.5;
const ACROSS: f64 = 0.3;
const ROOM: f64 = 0.3;
const RESIZE_AT: (f32, f32) = (0.03, 0.8);
/// Seconds to scroll one screen height (medium speed).
const SCREEN_TIME: f64 = 28.0;
/// Photos are drawn this much larger than their tile and slide inside it.
const PARALLAX: f32 = 0.1;
/// Columns are kept filled this far (screen heights) below the screen.
const LOOKAHEAD: f64 = 0.3;
const QUEUE: usize = 3;
const FADE_IN: f64 = 0.7;

/// Pure black, so OLED screens stay off where there are no photos.
const BACKGROUND: gdk::RGBA = gdk::RGBA::BLACK;
/// Black like the background: an empty cell shows nothing (OLED screens).
const PLACEHOLDER: gdk::RGBA = gdk::RGBA::BLACK;

/// Columns for a `width` × `height` screen.
fn column_count(width: f32, height: f32) -> usize {
    if height <= 0.0 {
        return 1;
    }
    ((width / (height * COLUMN)).round() as usize).clamp(2, 9)
}

/// Height of a photo with aspect `aspect`, kept within `range`, in a tile
/// `width` wide.
fn shaped_height(aspect: f32, width: f32, range: (f32, f32)) -> f32 {
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect.clamp(range.0, range.1)
    } else {
        1.0f32.clamp(range.0, range.1)
    };
    width / aspect
}

/// Height of a photo with aspect `aspect` in a column `width` wide.
fn tile_height(aspect: f32, width: f32) -> f32 {
    shaped_height(aspect, width, ASPECT)
}

/// Where to draw a photo in `tile` on a screen `screen_h` tall: covering
/// the tile, [`PARALLAX`] larger, and shifted so that it lags behind the
/// tile as the tile goes up.
fn parallax_rect(photo_w: f32, photo_h: f32, tile: Rect, screen_h: f32) -> Rect {
    let cover = fit_rect(photo_w, photo_h, tile, Fit::Cover);
    let (w, h) = (
        cover.width * (1.0 + PARALLAX),
        cover.height * (1.0 + PARALLAX),
    );
    let (cx, cy) = tile.center();
    // +1 entering at the bottom, -1 leaving at the top.
    let reach = (screen_h + tile.height) / 2.0;
    let u = if reach > 0.0 {
        ((cy - screen_h / 2.0) / reach).clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let slack = h - tile.height;
    Rect::new(cx - w / 2.0, cy - h / 2.0 - u * slack / 2.0, w, h)
}

fn lerp_rect(a: Rect, b: Rect, t: f32) -> Rect {
    let mix = |a: f32, b: f32| a + (b - a) * t;
    Rect::new(
        mix(a.x, b.x),
        mix(a.y, b.y),
        mix(a.width, b.width),
        mix(a.height, b.height),
    )
}

/// The `x` for which `Easing::InOutCubic` gives `y` (`0..=1`).
fn ease_inverse(y: f64) -> f64 {
    let y = y.clamp(0.0, 1.0);
    if y < 0.5 {
        (y / 4.0).cbrt()
    } else {
        1.0 - (2.0 * (1.0 - y)).cbrt() / 2.0
    }
}

#[derive(Debug)]
struct Item {
    photo: Photo,
    /// Top edge on the board's scrolling strip (logical pixels).
    top: f64,
    height: f64,
    born: f64,
}

/// Whether a wide photo grows or shrinks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resize {
    Grow,
    Shrink,
}

/// A photo with room for columns `first..first + count`, `item.height`
/// tall when wide; in one column (column `anchor`) it is `small` tall.
#[derive(Debug)]
struct Span {
    first: usize,
    count: usize,
    anchor: usize,
    small: f64,
    item: Item,
    resize: Resize,
    /// The resize starts when its top is this high (fraction of the
    /// screen height)…
    at: f32,
    /// …at this time.
    since: Option<f64>,
    /// The photos around it have been moved for good.
    settled: bool,
    /// Column width over column width plus gap, to tell when it reaches
    /// over a column.
    fill: f64,
}

impl Span {
    fn columns(&self) -> std::ops::Range<usize> {
        self.first..self.first + self.count
    }

    /// How far through the resize (`0..=1`) at `now`.
    fn progress(&self, now: f64, duration: f64) -> f64 {
        self.since
            .map_or(0.0, |since| ((now - since) / duration).clamp(0.0, 1.0))
    }

    /// How grown (`0` = in one column, `1` = wide) at `now`: shrinking
    /// is growing played backwards.
    fn grown(&self, now: f64, duration: f64) -> f64 {
        let t = self.progress(now, duration);
        match self.resize {
            Resize::Grow => t,
            Resize::Shrink => 1.0 - t,
        }
    }

    /// How wide (`0` = one column, `1` = all of them) and how tall
    /// (`0` = `small`, `1` = `item.height`) it is at `now`.
    fn shape(&self, now: f64, duration: f64) -> (f64, f64) {
        let u = self.grown(now, duration);
        (
            Easing::InOutCubic.apply(((u - ACROSS) / (1.0 - ACROSS)).clamp(0.0, 1.0)),
            Easing::InOutCubic.apply((u / TALL).min(1.0)),
        )
    }

    /// How grown (see [`Span::grown`]) it is when it starts to reach
    /// over column `column`.
    fn reaches(&self, column: usize) -> f64 {
        let last = self.first + self.count - 1;
        let side = if column < self.anchor {
            self.anchor - self.first
        } else {
            last - self.anchor
        };
        if side == 0 {
            return 0.0;
        }
        let near = column.abs_diff(self.anchor) as f64 - self.fill;
        let across = (near / side as f64).max(0.0);
        ACROSS + (1.0 - ACROSS) * ease_inverse(across)
    }

    /// How far (`0..=1`) the photos under it in column `column` have
    /// been pushed down at `now`: right under it they follow its height;
    /// beside it they make room just before it reaches their column
    /// (growing), or close up right after it leaves it (shrinking).
    fn pushed(&self, column: usize, now: f64, duration: f64) -> f64 {
        let u = self.grown(now, duration);
        if column == self.anchor {
            return self.shape(now, duration).1;
        }
        let end = self.reaches(column);
        let start = (end - ROOM).max(0.0);
        Easing::InOutCubic.apply(((u - start) / (end - start).max(1e-6)).clamp(0.0, 1.0))
    }

    /// How much (logical pixels) the photos below its top in column
    /// `column` are moved at `now`, until it settles.
    fn shift(&self, column: usize, now: f64, duration: f64, gap: f64) -> f64 {
        if self.settled || !self.columns().contains(&column) {
            return 0.0;
        }
        let start = match self.resize {
            Resize::Grow => 0.0,
            Resize::Shrink => 1.0,
        };
        let moved = self.pushed(column, now, duration) - start;
        if column == self.anchor {
            (self.item.height - self.small) * moved
        } else {
            (self.item.height + gap) * moved
        }
    }

    /// How far into the resize (`0..=1`, `0` before and after), to lift
    /// its shadow.
    fn moving(&self, now: f64, duration: f64) -> f32 {
        if self.since.is_none() {
            return 0.0;
        }
        let t = self.progress(now, duration);
        (t * std::f64::consts::PI).sin().max(0.0) as f32
    }
}

#[derive(Debug, Default)]
struct Column {
    items: VecDeque<Item>,
    /// Where the next photo goes on the strip.
    bottom: f64,
}

impl Column {
    /// The last photo, if it ends the column.
    fn last_alone(&self, gap: f64) -> Option<&Item> {
        self.items
            .back()
            .filter(|it| (it.top + it.height + gap - self.bottom).abs() < 0.5)
    }
}

/// The wide-photo cycle.
#[derive(Debug)]
enum Wide {
    /// Next wide photo wanted at this time.
    Idle { next: f64 },
    /// Asked for a photo for `count` columns at this time.
    Wanted { count: usize, since: f64 },
    /// Have the photo; placing it as soon as the columns allow.
    /// If `inside`, at first only where it does not touch the sides.
    Pending {
        count: usize,
        photo: Photo,
        since: f64,
        inside: bool,
    },
}

/// Where a wide photo can go: its first column and the top of the line
/// it sits on.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Placement {
    first: usize,
    top: f64,
}

pub struct Masonry {
    viewport: Viewport,
    speed: f64,
    columns: Vec<Column>,
    spans: VecDeque<Span>,
    queue: PhotoQueue,
    /// Scrolling starts with the first photo.
    start: Option<f64>,
    wide: Wide,
    /// Width, first column and resizes of the last wide photos.
    last_count: Option<usize>,
    last_first: Option<usize>,
    last_resizes: [Option<Resize>; 2],
    /// How many wide photos in a row span fewer columns than they were
    /// meant to.
    narrowed: usize,
}

pub fn new(ctx: &StyleContext) -> Result<Box<dyn Style>> {
    Ok(Box::new(Masonry::new(ctx)))
}

impl Masonry {
    fn new(ctx: &StyleContext) -> Self {
        let mut style = Self {
            viewport: ctx.viewport,
            speed: ctx.speed,
            columns: Vec::new(),
            spans: VecDeque::new(),
            queue: PhotoQueue::new(QUEUE),
            start: None,
            wide: Wide::Idle { next: 0.0 },
            last_count: None,
            last_first: None,
            last_resizes: [None; 2],
            narrowed: 0,
        };
        style.make_columns();
        style
    }

    fn make_columns(&mut self) {
        let vp = self.viewport;
        let n = column_count(vp.width, vp.height);
        let gap = f64::from(self.gap());
        let mut rng = rand::rng();
        self.columns = (0..n)
            .map(|_| Column {
                items: VecDeque::new(),
                // Ragged tops, like a real board.
                bottom: gap + f64::from(vp.height) * rng.random_range(0.0..0.12),
            })
            .collect();
        self.spans.clear();
        self.wide = self.idle(0.0);
    }

    fn idle(&self, now: f64) -> Wide {
        let wait = rand::rng().random_range(SPAN_EVERY.0..=SPAN_EVERY.1);
        Wide::Idle {
            next: now + wait / self.speed,
        }
    }

    fn gap(&self) -> f32 {
        (self.viewport.height * GAP).max(4.0)
    }

    fn radius(&self) -> f32 {
        (self.viewport.height * RADIUS).max(4.0)
    }

    fn column_width(&self) -> f32 {
        let n = self.columns.len().max(1) as f32;
        (self.viewport.width - self.gap() * (n + 1.0)) / n
    }

    /// Width of a photo over `count` columns.
    fn span_width(&self, count: usize) -> f32 {
        let count = count.max(1) as f32;
        self.column_width() * count + self.gap() * (count - 1.0)
    }

    fn column_x(&self, index: usize) -> f32 {
        let gap = self.gap();
        gap + index as f32 * (self.column_width() + gap)
    }

    fn resize_time(&self) -> f64 {
        RESIZE_TIME / self.speed
    }

    /// Logical pixels per second.
    fn scroll_speed(&self) -> f64 {
        f64::from(self.viewport.height) / SCREEN_TIME * self.speed
    }

    /// How far the board has scrolled at `now`.
    fn scroll(&self, now: f64) -> f64 {
        self.start
            .map_or(0.0, |start| (now - start).max(0.0) * self.scroll_speed())
    }

    /// How far down column `column` is kept filled at `now`: the
    /// look-ahead line, and further where a wide photo is to shrink, so
    /// that the photos moving up into its room are ready.
    fn fill_line(&self, column: usize, now: f64) -> f64 {
        let gap = f64::from(self.gap());
        let reserve: f64 = self
            .spans
            .iter()
            .filter(|s| s.resize == Resize::Shrink && !s.settled)
            .filter(|s| s.columns().contains(&column))
            .map(|s| {
                if column == s.anchor {
                    s.item.height - s.small
                } else {
                    s.item.height + gap
                }
            })
            .sum();
        self.scroll(now) + f64::from(self.viewport.height) * (1.0 + LOOKAHEAD) + reserve
    }

    /// Columns whose photos end above their fill line.
    fn short_columns(&self, now: f64) -> usize {
        (0..self.columns.len())
            .filter(|i| self.columns[*i].bottom < self.fill_line(*i, now))
            .count()
    }

    /// Puts queued photos at the bottom of the shortest columns.
    fn fill(&mut self, now: f64) {
        let scroll = self.scroll(now);
        let width = self.column_width();
        let gap = f64::from(self.gap());
        while !self.queue.is_empty() {
            let Some((index, column)) = self
                .columns
                .iter()
                .enumerate()
                .filter(|(i, c)| c.bottom < self.fill_line(*i, now))
                .min_by(|a, b| a.1.bottom.total_cmp(&b.1.bottom))
            else {
                break;
            };
            let showing = |p: &Photo| column.items.iter().any(|it| it.photo.path == p.path);
            let Some(photo) = self.queue.pop_unlike(showing) else {
                break;
            };
            let column = &mut self.columns[index];
            // A column that ran dry restarts at the top of the screen.
            let top = column.bottom.max(scroll + gap);
            let height = f64::from(tile_height(photo.width() / photo.height(), width));
            column.bottom = top + height + gap;
            column.items.push_back(Item {
                photo,
                top,
                height,
                born: now,
            });
        }
    }

    /// Picks how many columns the next wide photo spans: never the same as
    /// the last one.
    fn next_count(&self) -> Option<usize> {
        let n = self.columns.len();
        let fits: Vec<usize> = SPANS.iter().copied().filter(|k| *k <= n).collect();
        let fresh: Vec<usize> = fits
            .iter()
            .copied()
            .filter(|k| Some(*k) != self.last_count)
            .collect();
        let pool = if fresh.is_empty() { fits } else { fresh };
        if pool.is_empty() {
            return None;
        }
        Some(pool[rand::rng().random_range(0..pool.len())])
    }

    /// Grow or shrink, at random but never three times the same.
    fn next_resize(&self) -> Resize {
        match self.last_resizes {
            [Some(a), Some(b)] if a == b => match a {
                Resize::Grow => Resize::Shrink,
                Resize::Shrink => Resize::Grow,
            },
            _ if rand::rng().random_bool(0.5) => Resize::Grow,
            _ => Resize::Shrink,
        }
    }

    /// Whether `photo` is sharp enough to span `count` columns.
    fn sharp_for(&self, photo: &Photo, count: usize) -> bool {
        photo.width() >= self.span_width(count) * self.viewport.scale as f32 * 0.85
    }

    fn unsettled(&self) -> usize {
        self.spans.iter().filter(|s| !s.settled).count()
    }

    /// Whether column `column` belongs to a wide photo that has not
    /// finished resizing.
    fn busy(&self, column: usize) -> bool {
        self.spans
            .iter()
            .any(|s| !s.settled && s.columns().contains(&column))
    }

    /// A place, at random, for a photo over `count` columns at `now`,
    /// with its top below the screen, away from wide photos still to
    /// resize, and not where the last one went if there is another. The
    /// last photo of a column, if out of sight, may be stretched within
    /// [`ADJUST`] to reach the line.
    fn find_placement(&self, count: usize, now: f64, inside: bool) -> Option<Placement> {
        let n = self.columns.len();
        if count == 0 || count > n {
            return None;
        }
        let scroll = self.scroll(now);
        let below = scroll + f64::from(self.viewport.height);
        let gap = f64::from(self.gap());
        let width = self.column_width();
        let (short, tall) = (f64::from(width / ADJUST.1), f64::from(width / ADJUST.0));
        let places: Vec<Placement> = (0..=n - count)
            .filter(|first| !(*first..first + count).any(|c| self.busy(c)))
            .filter(|first| !inside || (*first > 0 && first + count < n))
            .filter_map(|first| {
                let (mut lo, mut hi, mut sum) = (below, f64::INFINITY, 0.0);
                for column in &self.columns[first..first + count] {
                    let natural = column.bottom.max(scroll + gap);
                    sum += natural;
                    match column.last_alone(gap).filter(|it| it.top > below) {
                        Some(last) => {
                            lo = lo.max(last.top + short + gap);
                            hi = hi.min(last.top + tall + gap);
                        }
                        None => {
                            lo = lo.max(natural);
                            hi = hi.min(natural);
                        }
                    }
                }
                if lo > hi {
                    return None;
                }
                let top = (sum / count as f64).clamp(lo, hi);
                Some(Placement { first, top })
            })
            .collect();
        let fresh: Vec<&Placement> = places
            .iter()
            .filter(|p| Some(p.first) != self.last_first)
            .collect();
        let pool: Vec<&Placement> = if fresh.is_empty() {
            places.iter().collect()
        } else {
            fresh
        };
        // Away from the sides more often: they fill up on their own.
        pool.choose_weighted(&mut rand::rng(), |p| {
            if p.first > 0 && p.first + count < n {
                INSIDE_WEIGHT
            } else {
                1.0
            }
        })
        .ok()
        .map(|p| **p)
    }

    /// Puts `photo` over `count` columns at `place`, lining up the columns:
    /// in one column if it is to grow, over all of them if it is to
    /// shrink.
    fn place_span(&mut self, photo: Photo, count: usize, place: Placement, now: f64) {
        let gap = f64::from(self.gap());
        let mut rng = rand::rng();
        let aspect = photo.width() / photo.height();
        let height = f64::from(shaped_height(aspect, self.span_width(count), SPAN_ASPECT))
            .min(f64::from(self.viewport.height) * SPAN_HEIGHT);
        let small = f64::from(tile_height(aspect, self.column_width())).min(height);
        let anchor = place.first + rng.random_range(0..count);
        let resize = self.next_resize();
        for (i, column) in self.columns.iter_mut().enumerate() {
            if !(place.first..place.first + count).contains(&i) {
                continue;
            }
            let ends = column.last_alone(gap).is_some();
            if let (true, Some(last)) = (ends, column.items.back_mut()) {
                if (column.bottom - place.top).abs() > 1e-6 {
                    last.height = place.top - gap - last.top;
                }
            }
            column.bottom = place.top
                + match (resize, i == anchor) {
                    (Resize::Shrink, _) => height + gap,
                    (Resize::Grow, true) => small + gap,
                    (Resize::Grow, false) => 0.0,
                };
        }
        self.spans.push_back(Span {
            first: place.first,
            count,
            anchor,
            small,
            item: Item {
                photo,
                top: place.top,
                height,
                born: now,
            },
            resize,
            at: rng.random_range(RESIZE_AT.0..=RESIZE_AT.1),
            since: None,
            settled: false,
            fill: f64::from(self.column_width() / (self.column_width() + self.gap())),
        });
        self.last_count = Some(count);
        self.last_first = Some(place.first);
        self.last_resizes = [self.last_resizes[1], Some(resize)];
    }

    /// Moves the photos around wide photo `index`, done resizing, for
    /// good.
    fn settle(&mut self, index: usize) {
        let gap = f64::from(self.gap());
        let duration = self.resize_time();
        let span = &self.spans[index];
        let top = span.item.top;
        let end = span.since.unwrap_or(0.0) + duration;
        let shifts: Vec<(usize, f64)> = span
            .columns()
            .map(|c| (c, span.shift(c, end, duration, gap)))
            .collect();
        for (c, shift) in shifts {
            let column = &mut self.columns[c];
            for item in column.items.iter_mut().filter(|it| it.top >= top - 0.5) {
                item.top += shift;
            }
            column.bottom += shift;
        }
        self.spans[index].settled = true;
    }

    /// Advances the wide-photo cycle.
    fn update_wide(&mut self, now: f64) {
        let wide = std::mem::replace(
            &mut self.wide,
            Wide::Idle {
                next: f64::INFINITY,
            },
        );
        self.wide = match wide {
            Wide::Idle { next }
                if now >= next && self.start.is_some() && self.unsettled() < SPANS_UNSETTLED =>
            {
                match self.next_count() {
                    Some(count) => Wide::Wanted { count, since: now },
                    None => self.idle(now),
                }
            }
            Wide::Wanted { since, .. } if now >= since + SPAN_WAIT => self.idle(now),
            Wide::Pending {
                count,
                photo,
                since,
                inside,
            } => {
                // As wide as asked, or narrower where other wide photos
                // still to resize leave fewer columns free.
                let mut narrower: Vec<usize> = SPANS
                    .iter()
                    .copied()
                    .filter(|k| *k < count && Some(*k) != self.last_count)
                    .filter(|_| {
                        self.narrowed < NARROWED_IN_A_ROW
                            && now >= since + SPAN_NARROWER / self.speed
                    })
                    .collect();
                narrower.shuffle(&mut rand::rng());
                let inside = inside && now < since + SPAN_INSIDE_WAIT / self.speed;
                // Narrower ones go away from the sides, or they would
                // only ever fill in beside the last one.
                let found = std::iter::once((count, inside))
                    .chain(narrower.into_iter().map(|k| (k, true)))
                    .find_map(|(k, inside)| {
                        self.find_placement(k, now, inside).map(|place| (k, place))
                    });
                if let Some((placed, place)) = found {
                    self.narrowed = if placed == count {
                        0
                    } else {
                        self.narrowed + 1
                    };
                    self.place_span(photo, placed, place, now);
                    self.idle(now)
                } else if now >= since + SPAN_PLACE_WAIT {
                    // No room: it joins the board as an ordinary photo.
                    self.queue.push(photo);
                    self.idle(now)
                } else {
                    Wide::Pending {
                        count,
                        photo,
                        since,
                        inside,
                    }
                }
            }
            other => other,
        };
        // Wide photos start growing or shrinking on screen, and settle.
        let scroll = self.scroll(now);
        let h = f64::from(self.viewport.height);
        let duration = self.resize_time();
        for i in 0..self.spans.len() {
            let span = &mut self.spans[i];
            if span.since.is_none() && span.item.top - scroll <= f64::from(span.at) * h {
                span.since = Some(now);
            }
            if !span.settled && span.since.is_some_and(|since| now >= since + duration) {
                self.settle(i);
            }
        }
    }

    /// Where a wide photo is drawn at `now`.
    fn span_rect(&self, span: &Span, now: f64) -> Rect {
        let y = (span.item.top - self.scroll(now)) as f32;
        let small = Rect::new(
            self.column_x(span.anchor),
            y,
            self.column_width(),
            span.small as f32,
        );
        let wide = Rect::new(
            self.column_x(span.first),
            y,
            self.span_width(span.count),
            span.item.height as f32,
        );
        let (across, tall) = span.shape(now, self.resize_time());
        let rect = lerp_rect(small, wide, across as f32);
        Rect::new(
            rect.x,
            y,
            rect.width,
            span.small as f32 + (span.item.height - span.small) as f32 * tall as f32,
        )
    }

    /// How much the photo at `top` in column `column` is moved at `now`
    /// by wide photos resizing.
    fn shift(&self, column: usize, top: f64, now: f64) -> f64 {
        let gap = f64::from(self.gap());
        let duration = self.resize_time();
        self.spans
            .iter()
            .filter(|s| !s.settled && top >= s.item.top - 0.5)
            .map(|s| s.shift(column, now, duration, gap))
            .sum()
    }

    /// A soft shadow, larger while a photo is `lift`ed (growing or
    /// shrinking).
    fn shadow(&self, lift: f32) -> Shadow {
        let h = self.viewport.height;
        Shadow::soft(
            h * (0.016 + 0.03 * lift),
            h * (0.006 + 0.012 * lift),
            0.6 + 0.15 * lift,
        )
    }

    fn push_tile(&self, layer: &mut Layer, item: &Item, tile: Rect, now: f64, lift: f32) {
        let vp = self.viewport;
        let radius = self.radius();
        if tile.bottom() < -radius * 2.0 || tile.y > vp.height + radius * 2.0 {
            return;
        }
        layer.push(
            SceneItem::color(PLACEHOLDER, tile)
                .corner_radius(radius)
                .shadow(self.shadow(lift)),
        );
        let photo = &item.photo;
        layer.push(
            SceneItem::texture(
                &photo.texture,
                parallax_rect(photo.width(), photo.height(), tile, vp.height),
            )
            .clip(tile)
            .corner_radius(radius)
            .opacity(fade_in(now, item.born, FADE_IN))
            .filter(gsk::ScalingFilter::Trilinear),
        );
    }

    /// Every photo of the columns and where it is drawn at `now`.
    fn tiles(&self, now: f64) -> Vec<(&Item, Rect)> {
        let width = self.column_width();
        let scroll = self.scroll(now);
        let mut tiles = Vec::new();
        for (i, column) in self.columns.iter().enumerate() {
            let x = self.column_x(i);
            for item in &column.items {
                let y = item.top + self.shift(i, item.top, now) - scroll;
                tiles.push((item, Rect::new(x, y as f32, width, item.height as f32)));
            }
        }
        tiles
    }

    fn draw(&self, now: f64, scene: &mut Scene) {
        let duration = self.resize_time();
        let layer = scene.push_layer(1.0, None);
        for (item, tile) in self.tiles(now) {
            self.push_tile(layer, item, tile, now, 0.0);
        }
        // Wide photos on top, the ones resizing last.
        let mut spans: Vec<&Span> = self.spans.iter().collect();
        spans.sort_by(|a, b| a.moving(now, duration).total_cmp(&b.moving(now, duration)));
        for span in spans {
            let lift = span.moving(now, duration);
            self.push_tile(layer, &span.item, self.span_rect(span, now), now, lift);
        }
    }
}

impl Style for Masonry {
    fn id(&self) -> &'static str {
        ID
    }

    fn photo_spec(&self) -> PhotoSpec {
        let vw = self.viewport.width.max(1.0);
        if let Wide::Wanted { count, .. } = self.wide {
            // Covering a box as wide as the photo will be.
            return PhotoSpec {
                fit: Fit::Cover,
                scale: (self.span_width(count) / vw).clamp(0.2, 1.0),
            };
        }
        // Contain keeps each photo's shape; a box this size gives even tall
        // portraits a column's width.
        let column = self.column_width() / vw;
        let aspect = vw / self.viewport.height.max(1.0);
        PhotoSpec {
            fit: Fit::Contain,
            scale: (column * aspect / 0.75).clamp(0.2, 0.6),
        }
    }

    fn photos_needed(&self, now: f64) -> usize {
        let wide = usize::from(matches!(self.wide, Wide::Wanted { .. }));
        (self.short_columns(now) + QUEUE + wide).saturating_sub(self.queue.len())
    }

    fn on_photo(&mut self, photo: Photo, now: f64) -> Result<()> {
        self.start.get_or_insert(now);
        if let Wide::Wanted { count, .. } = self.wide {
            if self.sharp_for(&photo, count) {
                // Where it can, half of them away from the sides.
                let inside = count + 2 <= self.columns.len() && rand::rng().random_bool(0.5);
                self.wide = Wide::Pending {
                    count,
                    photo,
                    since: now,
                    inside,
                };
                return Ok(());
            }
        }
        self.queue.push(photo);
        Ok(())
    }

    fn advance(&mut self, now: f64, scene: &mut Scene) -> Result<()> {
        self.update_wide(now);
        let scroll = self.scroll(now);
        for column in &mut self.columns {
            while column
                .items
                .front()
                .is_some_and(|it| it.top + it.height < scroll)
            {
                column.items.pop_front();
            }
        }
        while self
            .spans
            .front()
            .is_some_and(|s| s.settled && s.item.top + s.item.height < scroll)
        {
            self.spans.pop_front();
        }
        self.fill(now);
        scene.clear();
        scene.background = BACKGROUND;
        self.draw(now, scene);
        Ok(())
    }

    fn resize(&mut self, viewport: Viewport) -> Result<()> {
        let old = self.columns.len();
        self.viewport = viewport;
        if column_count(viewport.width, viewport.height) != old {
            // A different shape: start the board again (photos are dropped
            // and new ones requested).
            self.start = None;
            self.make_columns();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::common::sim::{photo, Sim};
    use super::*;

    #[test]
    fn columns_follow_the_screen() {
        assert_eq!(column_count(1920.0, 1080.0), 5);
        assert_eq!(column_count(1536.0, 864.0), 5);
        assert_eq!(column_count(1080.0, 1920.0), 2);
        assert_eq!(column_count(3440.0, 1440.0), 7);
    }

    #[test]
    fn photos_keep_their_shape_within_limits() {
        assert_eq!(tile_height(1.5, 300.0), 200.0);
        assert_eq!(tile_height(0.75, 300.0), 400.0);
        // Very tall or very wide photos are cropped to the limits.
        assert!((tile_height(0.2, 300.0) - 300.0 / ASPECT.0).abs() < 1e-3);
        assert!((tile_height(5.0, 300.0) - 300.0 / ASPECT.1).abs() < 1e-3);
        // Wide photos are never taller than wide.
        assert!(shaped_height(0.5, 900.0, SPAN_ASPECT) < 900.0);
    }

    #[test]
    fn photos_slide_inside_their_tiles() {
        let h = 864.0;
        let at = |y: f32| parallax_rect(1600.0, 900.0, Rect::new(10.0, y, 300.0, 200.0), h);
        let mut last = f32::INFINITY;
        for y in [-200.0, 0.0, 200.0, 332.0, 500.0, 864.0, 1000.0] {
            let tile = Rect::new(10.0, y, 300.0, 200.0);
            let r = at(y);
            // Always covers its tile…
            assert!(r.x <= tile.x && r.right() >= tile.right(), "{r:?}");
            assert!(
                r.y <= tile.y + 1e-3 && r.bottom() >= tile.bottom() - 1e-3,
                "{r:?}"
            );
            // …and lags behind it: the higher the tile, the lower the
            // photo sits in it.
            let offset = r.y - tile.y;
            assert!(offset <= last + 1e-3, "{offset} after {last}");
            last = offset;
        }
        // Centred halfway up the screen.
        let r = at(332.0);
        assert!((r.center().1 - 432.0).abs() < 1e-3);
    }

    #[test]
    fn easing_can_be_undone() {
        for step in 0..=20 {
            let x = f64::from(step) / 20.0;
            let y = Easing::InOutCubic.apply(x);
            assert!((ease_inverse(y) - x).abs() < 1e-9, "{x}");
        }
    }

    #[test]
    fn wide_photos_change_width_and_resize() {
        let mut board = Masonry::new(&StyleContext::new(Viewport::default(), 1.0));
        assert_eq!(board.columns.len(), 5);
        let mut seen = [false; 5];
        for _ in 0..80 {
            let count = board.next_count().unwrap();
            assert!(SPANS.contains(&count));
            assert_ne!(Some(count), board.last_count);
            board.last_count = Some(count);
            seen[count] = true;
            let resize = board.next_resize();
            assert!(board.last_resizes != [Some(resize); 2]);
            board.last_resizes = [board.last_resizes[1], Some(resize)];
        }
        assert!(seen[2] && seen[3] && seen[4]);
        // Two columns (a portrait screen): a wide photo covers both.
        let mut narrow = Masonry::new(&StyleContext::new(Viewport::new(1080.0, 1920.0, 1.0), 1.0));
        assert_eq!(narrow.columns.len(), 2);
        narrow.last_count = Some(2);
        assert_eq!(narrow.next_count(), Some(2));
    }

    /// A board (not scrolled yet) with one photo per column ending at
    /// `bottoms`, below the screen.
    fn board_with(bottoms: &[f64]) -> Masonry {
        let mut board = Masonry::new(&StyleContext::new(Viewport::default(), 1.0));
        board.start = Some(0.0);
        let gap = f64::from(board.gap());
        let width = f64::from(board.column_width());
        for (column, bottom) in board.columns.iter_mut().zip(bottoms) {
            let height = width / 1.5;
            column.items.push_back(Item {
                photo: photo(0),
                top: bottom - gap - height,
                height,
                born: 0.0,
            });
            column.bottom = *bottom;
        }
        board
    }

    fn big_photo(id: usize) -> Photo {
        use glib::prelude::*;
        use gtk::glib;
        let (w, h) = (1700, 960);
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
            std::sync::Arc::from(std::path::Path::new(&format!("/photos/big{id}.jpg"))),
        )
    }

    #[test]
    fn wide_photo_starts_on_an_even_line() {
        let h = 1080.0;
        for last in [Resize::Grow, Resize::Shrink] {
            let mut board = board_with(&[h * 1.5, h * 1.42, h * 1.6, h * 1.55, h * 1.3]);
            board.last_resizes = [Some(last), Some(last)];
            let gap = f64::from(board.gap());
            let width = board.column_width();
            let place = board
                .find_placement(3, 0.0, false)
                .expect("a place for 3 columns");
            assert!(place.top > h, "{place:?}");
            let before: Vec<f64> = board.columns.iter().map(|c| c.bottom).collect();
            board.place_span(big_photo(0), 3, place, 0.0);
            let span = board.spans.back().unwrap();
            assert_ne!(span.resize, last);
            assert_eq!((span.first, span.count), (place.first, 3));
            for (i, column) in board.columns.iter().enumerate() {
                if !span.columns().contains(&i) {
                    assert_eq!(column.bottom, before[i]);
                    continue;
                }
                // The stretched photo ends on the line, within its limits.
                let last = column.items.back().unwrap();
                assert!((last.top + last.height + gap - place.top).abs() < 1e-6);
                let aspect = width / last.height as f32;
                assert!(
                    (ADJUST.0 - 1e-3..=ADJUST.1 + 1e-3).contains(&aspect),
                    "{aspect}"
                );
                // The next photo goes right under the wide photo as it is
                // now.
                let room = match (span.resize, i == span.anchor) {
                    (Resize::Shrink, _) => span.item.height + gap,
                    (Resize::Grow, true) => span.small + gap,
                    (Resize::Grow, false) => 0.0,
                };
                assert!((column.bottom - place.top - room).abs() < 1e-6);
            }
            // Its columns are busy until it settles.
            assert!(board.find_placement(5, 0.0, false).is_none());
        }
    }

    #[test]
    fn photos_on_screen_are_not_stretched() {
        let h = 1080.0;
        // Columns ending on screen: only a line at the lowest bottom, below
        // the screen, would do, and no column can reach it.
        let board = board_with(&[h * 0.6, h * 0.9, h * 0.7, h * 0.8, h * 0.5]);
        assert_eq!(board.find_placement(2, 0.0, false), None);
        // Different ends below the screen cannot all be met either when
        // they are too far apart.
        let mut board = board_with(&[h * 1.2, h * 2.0, h * 1.2, h * 2.0, h * 1.2]);
        for c in &mut board.columns {
            c.items.clear();
        }
        assert_eq!(board.find_placement(2, 0.0, false), None);
        assert!(board.find_placement(1, 0.0, false).is_some());
    }

    /// Nothing is drawn on top of anything else at `now` (wide photos
    /// still resizing aside).
    fn assert_no_overlap(board: &Masonry, now: f64) {
        let duration = board.resize_time();
        let mut rects: Vec<Rect> = board.tiles(now).iter().map(|t| t.1).collect();
        rects.extend(
            board
                .spans
                .iter()
                .filter(|s| s.moving(now, duration) == 0.0)
                .map(|s| board.span_rect(s, now)),
        );
        for (i, a) in rects.iter().enumerate() {
            for b in &rects[i + 1..] {
                let across = a.x.max(b.x) < a.right().min(b.right()) - 0.5;
                let along = a.y.max(b.y) < a.bottom().min(b.bottom()) - 0.5;
                assert!(!(across && along), "{a:?} and {b:?} at {now}");
            }
        }
    }

    #[test]
    fn photos_make_room_and_close_up() {
        for last in [Resize::Grow, Resize::Shrink] {
            let mut board = board_with(&[1500.0; 5]);
            let gap = f64::from(board.gap());
            board.last_resizes = [Some(last), Some(last)];
            let place = board.find_placement(3, 0.0, false).unwrap();
            board.place_span(big_photo(0), 3, place, 0.0);
            let span = board.spans.back().unwrap();
            let (resize, anchor) = (span.resize, span.anchor);
            let (small, height) = (span.small, span.item.height);
            let neighbour = span.columns().find(|c| *c != anchor).unwrap();
            // Photos 200 high under it in every column.
            let mut next = 1;
            while board.columns.iter().any(|c| c.bottom < 4000.0) {
                let index = (0..board.columns.len())
                    .min_by(|a, b| {
                        board.columns[*a]
                            .bottom
                            .total_cmp(&board.columns[*b].bottom)
                    })
                    .unwrap();
                let column = &mut board.columns[index];
                let top = column.bottom;
                column.bottom += 200.0 + gap;
                column.items.push_back(Item {
                    photo: photo(next),
                    top,
                    height: 200.0,
                    born: 0.0,
                });
                next += 1;
            }
            assert_no_overlap(&board, 0.0);
            // Where the first photo under its top in `column` is drawn.
            let first_under = |board: &Masonry, column: usize, now: f64| {
                let x = board.column_x(column);
                board
                    .tiles(now)
                    .iter()
                    .filter(|(it, r)| r.x == x && it.top >= place.top - 0.5)
                    .map(|(_, r)| f64::from(r.y) + board.scroll(now))
                    .fold(f64::INFINITY, f64::min)
            };
            let before = first_under(&board, neighbour, 0.0);
            // Scroll until it resizes.
            let mut now = 0.0;
            while board.spans.back().unwrap().since.is_none() {
                now += 0.1;
                board.update_wide(now);
                assert!(now < 120.0, "never resized");
            }
            let duration = board.resize_time();
            let span = board.spans.back().unwrap();
            let rect = board.span_rect(span, now);
            assert!(rect.y > 0.0 && rect.y < board.viewport.height, "{rect:?}");
            // It changes height (in its column) and width.
            let quarter = match resize {
                Resize::Grow => now + duration / 4.0,
                Resize::Shrink => now + duration * 3.0 / 4.0,
            };
            let early = board.span_rect(span, quarter);
            assert!((early.width - board.column_width()).abs() < 0.5);
            let early_height = f64::from(early.height);
            assert!(early_height < height - 1.0 && early_height > small + 1.0);
            let later = match resize {
                Resize::Grow => now + duration * 0.65,
                Resize::Shrink => now + duration * 0.35,
            };
            let mid = board.span_rect(span, later);
            assert!(mid.width > board.column_width() + 1.0);
            assert!(mid.width < board.span_width(3) - 1.0);
            assert!(span.moving(now + duration / 2.0, duration) > 0.9);
            // It never reaches over the photos beside it: they make room
            // first (growing), or close up once it has left (shrinking).
            for step in 0..=80 {
                let at = now + duration * f64::from(step) / 80.0;
                let rect = board.span_rect(board.spans.back().unwrap(), at);
                let bottom = f64::from(rect.bottom()) + board.scroll(at);
                for column in place.first..place.first + 3 {
                    let x = board.column_x(column);
                    let over =
                        rect.x < x + board.column_width() - 0.5 && rect.x + rect.width > x + 0.5;
                    if over {
                        let under = first_under(&board, column, at);
                        assert!(under >= bottom + gap - 0.5, "{step}: {under} < {bottom}");
                    }
                }
            }
            // The photos beside it move: down when it grows, up when it
            // shrinks, by its height.
            let expected = match resize {
                Resize::Grow => height + gap,
                Resize::Shrink => -(height + gap),
            };
            let moved = first_under(&board, neighbour, now + duration - 1e-6) - before;
            assert!((moved - expected).abs() < 0.1, "{moved} vs {expected}");
            // Then for good, with nothing on top of anything.
            let bottoms: Vec<f64> = board.columns.iter().map(|c| c.bottom).collect();
            let end = now + duration + 0.05;
            board.update_wide(end);
            assert!(board.spans.back().unwrap().settled);
            assert!((first_under(&board, neighbour, end) - before - expected).abs() < 1e-3);
            let moved = board.columns[neighbour].bottom - bottoms[neighbour];
            assert!((moved - expected).abs() < 1e-3);
            let moved = board.columns[anchor].bottom - bottoms[anchor];
            let expected = match resize {
                Resize::Grow => height - small,
                Resize::Shrink => small - height,
            };
            assert!((moved - expected).abs() < 1e-3, "{moved} vs {expected}");
            assert_no_overlap(&board, end);
        }
    }

    #[test]
    fn board_scrolls_and_releases_photos() {
        let mut sim = Sim::new(ID, Viewport::new(1536.0, 864.0, 1.25), 1.6);
        sim.run(10.0, 1.0 / 30.0);
        let filled = sim.alive();
        assert!(sim.scene.item_count() >= 10, "{}", sim.scene.item_count());
        sim.run(600.0, 0.1);
        assert_eq!(sim.empty_frames, 0);
        // The board keeps moving…
        assert!(sim.delivered > filled * 3, "{} vs {filled}", sim.delivered);
        // …with about the same number of photos.
        assert!(
            sim.max_alive <= filled + 12,
            "{} vs {filled}",
            sim.max_alive
        );
    }

    #[test]
    fn shortest_column_gets_the_next_photo() {
        let mut board = Masonry::new(&StyleContext::new(Viewport::default(), 1.0));
        for c in &mut board.columns {
            c.bottom = 500.0;
        }
        board.columns[3].bottom = 100.0;
        board.queue.push(photo(0));
        board.fill(0.0);
        assert_eq!(board.columns[3].items.len(), 1);
        assert!(board
            .columns
            .iter()
            .enumerate()
            .all(|(i, c)| i == 3 || c.items.is_empty()));
    }

    #[test]
    fn wide_photos_come_and_go() {
        let mut board = Masonry::new(&StyleContext::new(Viewport::default(), 1.6));
        let mut scene = Scene::new();
        let (mut now, mut next) = (0.0, 0);
        let mut counts = Vec::new();
        let mut places = Vec::new();
        let mut heights = Vec::new();
        let (mut most_spans, mut most_items, mut resized) = (0, 0, 0);
        while now < 600.0 {
            for _ in 0..board.photos_needed(now).min(4) {
                let p = if matches!(board.wide, Wide::Wanted { .. }) {
                    big_photo(next)
                } else {
                    photo(next)
                };
                next += 1;
                board.on_photo(p, now).unwrap();
            }
            board.advance(now, &mut scene).unwrap();
            if let Some(span) = board.spans.back().filter(|s| s.item.born == now) {
                counts.push(span.count);
                places.push((span.first, span.count, span.anchor));
                heights.push(span.at);
            }
            resized += board.spans.iter().filter(|s| s.since == Some(now)).count();
            most_spans = most_spans.max(board.spans.len());
            let items: usize = board.columns.iter().map(|c| c.items.len()).sum();
            most_items = most_items.max(items);
            let duration = board.resize_time();
            if board.spans.iter().all(|s| s.moving(now, duration) == 0.0) {
                assert_no_overlap(&board, now);
            }
            // No column ends on screen, even while photos move up into the
            // room a wide one leaves: they were ready.
            if now > 5.0 {
                let mut ends = vec![f32::NEG_INFINITY; board.columns.len()];
                let width = board.column_width() + board.gap();
                for (_, tile) in board.tiles(now) {
                    let c = ((tile.x - board.gap()) / width).round() as usize;
                    ends[c] = ends[c].max(tile.bottom());
                }
                for end in ends {
                    assert!(
                        end > board.viewport.height,
                        "column ends on screen at {now}"
                    );
                }
            }
            now += 0.1;
        }
        assert!(counts.len() >= 18, "{counts:?}");
        // Wide photos go anywhere, not only against the sides, and grow
        // from any of their columns.
        let inside = places
            .iter()
            .filter(|(f, c, _)| *f > 0 && f + c < 5)
            .count();
        assert!(inside * 7 >= places.len(), "{places:?}");
        let starts: std::collections::BTreeSet<usize> = places.iter().map(|p| p.0).collect();
        assert!(
            starts.len() >= 3 && starts.contains(&1) && starts.contains(&2),
            "{places:?}"
        );
        assert!(
            places.iter().any(|(f, c, a)| a > f && *a < f + c - 1),
            "{places:?}"
        );
        // They grow or shrink anywhere on the screen, near the top too.
        assert!(heights.iter().any(|h| *h < 0.25), "{heights:?}");
        assert!(heights.iter().any(|h| *h > 0.5), "{heights:?}");
        // Every width shows up, the widest too.
        for count in SPANS {
            assert!(counts.contains(&count), "{count} never: {counts:?}");
        }
        // Never the same width twice in a row.
        assert!(counts.windows(2).all(|w| w[0] != w[1]), "{counts:?}");
        // Every wide photo grows or shrinks once it reaches the screen.
        let waiting = board.spans.iter().filter(|s| s.since.is_none()).count();
        assert_eq!(resized + waiting, counts.len());
        // Old ones are released.
        assert!(most_spans <= 6, "{most_spans}");
        assert!(most_items <= 60, "{most_items}");
    }
}
