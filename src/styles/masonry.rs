//! Masonry (a Pinterest-like board): columns of photos with rounded corners,
//! each at its own shape (no cropping beyond extreme panoramas or tall
//! strips), scrolling up slowly, every column at its own speed. Photos that
//! leave the top are released and new ones join each column at the bottom.

use std::collections::VecDeque;

use anyhow::Result;
use gtk::{gdk, gsk};
use rand::RngExt;

use super::common::{fade_in, PhotoQueue};
use super::{Fit, Photo, PhotoSpec, Scene, SceneItem, Style, StyleContext, Viewport};
use crate::saver::geometry::{fit_rect, Rect};

pub const ID: &str = "masonry";

/// Target column width, as a fraction of the screen height.
const COLUMN: f32 = 0.34;
/// Space between photos and corner radius, as fractions of the height.
const GAP: f32 = 0.014;
const RADIUS: f32 = 0.018;
/// Photo shapes (width / height) are kept within this range.
const ASPECT: (f32, f32) = (0.55, 2.0);
/// Seconds to scroll one screen height (medium speed), and how much each
/// column's speed varies.
const SCREEN_TIME: f64 = 40.0;
const SPEED_SPREAD: f64 = 0.18;
/// Columns are kept filled this far (screen heights) below the screen.
const LOOKAHEAD: f64 = 0.6;
const QUEUE: usize = 3;
const FADE_IN: f64 = 0.7;

const BACKGROUND: gdk::RGBA = gdk::RGBA::new(0.065, 0.065, 0.075, 1.0);
const PLACEHOLDER: gdk::RGBA = gdk::RGBA::new(0.13, 0.13, 0.15, 1.0);

/// Columns for a `width` × `height` screen.
fn column_count(width: f32, height: f32) -> usize {
    if height <= 0.0 {
        return 1;
    }
    ((width / (height * COLUMN)).round() as usize).clamp(2, 9)
}

/// Height of a photo with aspect `aspect` in a column `width` wide.
fn tile_height(aspect: f32, width: f32) -> f32 {
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect.clamp(ASPECT.0, ASPECT.1)
    } else {
        1.0
    };
    width / aspect
}

#[derive(Debug)]
struct Item {
    photo: Photo,
    /// Top edge on the column's own scrolling strip (logical pixels).
    top: f64,
    height: f64,
    born: f64,
}

#[derive(Debug)]
struct Column {
    items: VecDeque<Item>,
    /// Logical pixels per second.
    speed: f64,
    /// Where the next photo goes on the strip.
    bottom: f64,
}

impl Column {
    /// How far the strip has scrolled at `now`.
    fn scroll(&self, now: f64, start: Option<f64>) -> f64 {
        start.map_or(0.0, |start| (now - start).max(0.0) * self.speed)
    }
}

pub struct Masonry {
    viewport: Viewport,
    speed: f64,
    columns: Vec<Column>,
    queue: PhotoQueue,
    /// Scrolling starts with the first photo.
    start: Option<f64>,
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
            queue: PhotoQueue::new(QUEUE),
            start: None,
        };
        style.make_columns();
        style
    }

    fn make_columns(&mut self) {
        let vp = self.viewport;
        let n = column_count(vp.width, vp.height);
        let base = f64::from(vp.height) / SCREEN_TIME * self.speed;
        let gap = f64::from(self.gap());
        let mut rng = rand::rng();
        self.columns = (0..n)
            .map(|_| Column {
                items: VecDeque::new(),
                speed: base * rng.random_range(1.0 - SPEED_SPREAD..=1.0 + SPEED_SPREAD),
                // Ragged tops, like a real board.
                bottom: gap + f64::from(vp.height) * rng.random_range(0.0..0.12),
            })
            .collect();
    }

    fn gap(&self) -> f32 {
        (self.viewport.height * GAP).max(4.0)
    }

    fn column_width(&self) -> f32 {
        let n = self.columns.len().max(1) as f32;
        (self.viewport.width - self.gap() * (n + 1.0)) / n
    }

    /// Columns whose photos end above the look-ahead line.
    fn short_columns(&self, now: f64) -> usize {
        let limit = f64::from(self.viewport.height) * (1.0 + LOOKAHEAD);
        self.columns
            .iter()
            .filter(|c| c.bottom - c.scroll(now, self.start) < limit)
            .count()
    }

    /// Puts queued photos at the bottom of the shortest columns.
    fn fill(&mut self, now: f64) {
        let limit = f64::from(self.viewport.height) * (1.0 + LOOKAHEAD);
        let width = self.column_width();
        let gap = f64::from(self.gap());
        while !self.queue.is_empty() {
            let start = self.start;
            let Some((index, _)) = self
                .columns
                .iter()
                .enumerate()
                .map(|(i, c)| (i, c.bottom - c.scroll(now, start)))
                .filter(|(_, b)| *b < limit)
                .min_by(|a, b| a.1.total_cmp(&b.1))
            else {
                break;
            };
            let column = &self.columns[index];
            let showing = |p: &Photo| column.items.iter().any(|it| it.photo.path == p.path);
            let Some(photo) = self.queue.pop_unlike(showing) else {
                break;
            };
            let column = &mut self.columns[index];
            let scroll = column.scroll(now, start);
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

    fn draw(&self, now: f64, scene: &mut Scene) {
        let vp = self.viewport;
        let gap = self.gap();
        let width = self.column_width();
        let radius = (vp.height * RADIUS).max(4.0);
        let layer = scene.push_layer(1.0, None);
        for (i, column) in self.columns.iter().enumerate() {
            let x = gap + i as f32 * (width + gap);
            let scroll = column.scroll(now, self.start);
            for item in &column.items {
                let y = (item.top - scroll) as f32;
                let tile = Rect::new(x, y, width, item.height as f32);
                if tile.bottom() < 0.0 || tile.y > vp.height {
                    continue;
                }
                let opacity = fade_in(now, item.born, FADE_IN);
                if opacity < 1.0 {
                    layer.push(SceneItem::color(PLACEHOLDER, tile).corner_radius(radius));
                }
                let rect = fit_rect(item.photo.width(), item.photo.height(), tile, Fit::Cover);
                layer.push(
                    SceneItem::texture(&item.photo.texture, rect)
                        .clip(tile)
                        .corner_radius(radius)
                        .opacity(opacity)
                        .filter(gsk::ScalingFilter::Trilinear),
                );
            }
        }
    }
}

impl Style for Masonry {
    fn id(&self) -> &'static str {
        ID
    }

    fn photo_spec(&self) -> PhotoSpec {
        // Contain keeps each photo's shape; a box this size gives even tall
        // portraits a column's width.
        let column = self.column_width() / self.viewport.width.max(1.0);
        let aspect = self.viewport.width / self.viewport.height.max(1.0);
        PhotoSpec {
            fit: Fit::Contain,
            scale: (column * aspect / 0.75).clamp(0.2, 0.6),
        }
    }

    fn photos_needed(&self, now: f64) -> usize {
        (self.short_columns(now) + QUEUE).saturating_sub(self.queue.len())
    }

    fn on_photo(&mut self, photo: Photo, now: f64) -> Result<()> {
        self.start.get_or_insert(now);
        self.queue.push(photo);
        Ok(())
    }

    fn advance(&mut self, now: f64, scene: &mut Scene) -> Result<()> {
        let start = self.start;
        for column in &mut self.columns {
            let scroll = column.scroll(now, start);
            while column
                .items
                .front()
                .is_some_and(|it| it.top + it.height < scroll)
            {
                column.items.pop_front();
            }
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
            self.make_columns();
            self.start = None;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::common::sim::Sim;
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
        board.queue.push(super::super::common::sim::photo(0));
        board.fill(0.0);
        assert_eq!(board.columns[3].items.len(), 1);
        assert!(board
            .columns
            .iter()
            .enumerate()
            .all(|(i, c)| i == 3 || c.items.is_empty()));
    }
}
