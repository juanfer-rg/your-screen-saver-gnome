//! Sliding Panels: the screen is split into 2 or 3 panels (columns or rows,
//! whichever crops the photos less). Every few seconds one panel's photo is
//! pushed out by a new one sliding in along the panel; once every panel has
//! changed, a whole new set of panels slides in from the edges.

use anyhow::Result;
use gtk::gdk;
use rand::RngExt;

use super::common::PhotoQueue;
use super::{
    Easing, Fit, Photo, PhotoSpec, Scene, SceneItem, Shadow, Style, StyleContext, Viewport,
};
use crate::saver::easing::progress;
use crate::saver::geometry::{fit_rect, inset_tile, panel_gap, Rect};

pub const ID: &str = "sliding_panels";

/// Seconds between changes, of a push and of a new layout (medium speed).
const INTERVAL: f64 = 4.5;
const PUSH: f64 = 1.2;
const LAYOUT: f64 = 1.4;
/// Delay between the panels of a new layout.
const STAGGER: f64 = 0.22;
/// Photos kept ready (enough for a layout of 3 panels).
const QUEUE: usize = 3;
/// With fewer photos than a layout wants, wait this long before using
/// what there is.
const WAIT: f64 = 2.0;

const BACKGROUND: gdk::RGBA = gdk::RGBA::new(0.0, 0.0, 0.0, 1.0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Direction {
    Columns,
    Rows,
}

/// Areas (fractions of the screen) of `n` equal panels.
fn panel_areas(n: usize, direction: Direction) -> Vec<Rect> {
    let n = n.max(1);
    let step = 1.0 / n as f32;
    (0..n)
        .map(|i| {
            let start = i as f32 * step;
            // The last one ends exactly at the edge.
            let size = if i + 1 == n { 1.0 - start } else { step };
            match direction {
                Direction::Columns => Rect::new(start, 0.0, size, 1.0),
                Direction::Rows => Rect::new(0.0, start, 1.0, size),
            }
        })
        .collect()
}

/// Fraction of a photo with aspect `photo` cropped away in a box with
/// aspect `panel` (both width / height).
fn crop(photo: f32, panel: f32) -> f32 {
    if photo <= 0.0 || panel <= 0.0 || !photo.is_finite() {
        return 1.0;
    }
    1.0 - (photo / panel).min(panel / photo)
}

/// Columns or rows, whichever crops `aspects` less in `n` equal panels of a
/// screen with aspect `screen`.
fn choose_direction(aspects: &[f32], screen: f32) -> Direction {
    let n = aspects.len().max(1) as f32;
    let total = |panel: f32| aspects.iter().map(|&a| crop(a, panel)).sum::<f32>();
    if total(screen / n) <= total(screen * n) {
        Direction::Columns
    } else {
        Direction::Rows
    }
}

#[derive(Debug)]
struct Panel {
    area: Rect,
    photo: Photo,
}

#[derive(Debug)]
enum Change {
    /// A new set of panels slides in over the old one.
    Layout {
        old: Vec<Panel>,
        /// Unit vector of the side each new panel comes from.
        sides: Vec<(f32, f32)>,
        start: f64,
    },
    /// `new` pushes the photo of panel `panel` out, coming from `side`.
    Push {
        panel: usize,
        new: Photo,
        side: (f32, f32),
        start: f64,
    },
}

pub struct SlidingPanels {
    viewport: Viewport,
    speed: f64,
    phase: f64,
    panels: Vec<Panel>,
    direction: Direction,
    change: Option<Change>,
    queue: PhotoQueue,
    /// Panels still to be pushed before the next layout.
    pushes: Vec<usize>,
    next_event: f64,
    /// Panels the next layout wants, and since when it waits for photos.
    wanted: Option<(usize, f64)>,
    layouts: u64,
}

pub fn new(ctx: &StyleContext) -> Result<Box<dyn Style>> {
    Ok(Box::new(SlidingPanels::new(ctx)))
}

impl SlidingPanels {
    fn new(ctx: &StyleContext) -> Self {
        Self {
            viewport: ctx.viewport,
            speed: ctx.speed,
            phase: ctx.phase,
            panels: Vec::new(),
            direction: Direction::Columns,
            change: None,
            queue: PhotoQueue::new(QUEUE),
            pushes: Vec::new(),
            next_event: 0.0,
            wanted: None,
            layouts: 0,
        }
    }

    fn secs(&self, medium: f64) -> f64 {
        medium / self.speed
    }

    fn change_end(&self, change: &Change) -> f64 {
        match change {
            Change::Layout { start, sides, .. } => {
                start
                    + self.secs(LAYOUT)
                    + self.secs(STAGGER) * sides.len().saturating_sub(1) as f64
            }
            Change::Push { start, .. } => start + self.secs(PUSH),
        }
    }

    fn update(&mut self, now: f64) {
        if let Some(change) = &self.change {
            if now < self.change_end(change) {
                return;
            }
            match self.change.take() {
                Some(Change::Push { panel, new, .. }) => {
                    if let Some(p) = self.panels.get_mut(panel) {
                        p.photo = new;
                    }
                }
                Some(Change::Layout { .. }) => {} // The old panels go away.
                None => {}
            }
            let pause = if self.layouts == 1 && self.pushes.len() == self.panels.len() {
                // After the first layout, each monitor waits its own time.
                self.secs(INTERVAL) * (0.5 + self.phase)
            } else {
                self.secs(INTERVAL)
            };
            self.next_event = now + pause;
        }
        if now < self.next_event {
            return;
        }
        let mut rng = rand::rng();
        if let Some(panel) = self.pushes.last().copied() {
            let on_screen = |p: &Photo| self.panels.iter().any(|q| q.photo.path == p.path);
            let Some(new) = self.queue.pop_unlike(on_screen) else {
                return;
            };
            self.pushes.pop();
            let sign = if rng.random_bool(0.5) { 1.0 } else { -1.0 };
            let side = match self.direction {
                Direction::Columns => (0.0, sign),
                Direction::Rows => (sign, 0.0),
            };
            self.change = Some(Change::Push {
                panel,
                new,
                side,
                start: now,
            });
            return;
        }
        // A new layout.
        let (n, since) = *self
            .wanted
            .get_or_insert_with(|| (rng.random_range(2..=QUEUE), now));
        let n = if self.queue.len() >= n {
            n
        } else if now >= since + WAIT && !self.queue.is_empty() {
            self.queue.len()
        } else {
            return;
        };
        self.wanted = None;
        let photos: Vec<Photo> = (0..n).filter_map(|_| self.queue.pop()).collect();
        let aspects: Vec<f32> = photos.iter().map(|p| p.width() / p.height()).collect();
        let vp = self.viewport;
        self.direction = choose_direction(&aspects, vp.width / vp.height);
        let flip = rng.random_bool(0.5);
        let sides = (0..n)
            .map(|i| {
                let sign = if (i % 2 == 0) ^ flip { -1.0 } else { 1.0 };
                match self.direction {
                    Direction::Columns => (0.0, sign),
                    Direction::Rows => (sign, 0.0),
                }
            })
            .collect();
        let old = std::mem::replace(
            &mut self.panels,
            panel_areas(n, self.direction)
                .into_iter()
                .zip(photos)
                .map(|(area, photo)| Panel { area, photo })
                .collect(),
        );
        self.change = Some(Change::Layout {
            old,
            sides,
            start: now,
        });
        self.layouts += 1;
        // Then every panel changes once, in random order.
        self.pushes = (0..n).collect();
        for i in (1..n).rev() {
            self.pushes.swap(i, rng.random_range(0..=i));
        }
    }

    fn panel_box(&self, area: Rect) -> Rect {
        let vp = self.viewport;
        let rect = Rect::new(
            area.x * vp.width,
            area.y * vp.height,
            area.width * vp.width,
            area.height * vp.height,
        );
        inset_tile(rect, vp.rect(), panel_gap(vp.height) * 1.5)
    }

    /// Photo of `panel` drawn in `tile` moved by `offset`, clipped to `clip`.
    fn photo_item(photo: &Photo, tile: Rect, offset: (f32, f32), clip: Rect) -> SceneItem {
        let r = fit_rect(photo.width(), photo.height(), tile, Fit::Cover);
        SceneItem::texture(
            &photo.texture,
            Rect::new(r.x + offset.0, r.y + offset.1, r.width, r.height),
        )
        .clip(clip)
    }

    fn draw(&self, now: f64, scene: &mut Scene) {
        let vp = self.viewport;
        let layer = scene.push_layer(1.0, None);
        match &self.change {
            Some(Change::Layout { old, sides, start }) => {
                for panel in old {
                    let tile = self.panel_box(panel.area);
                    layer.push(Self::photo_item(&panel.photo, tile, (0.0, 0.0), tile));
                }
                for (i, (panel, side)) in self.panels.iter().zip(sides).enumerate() {
                    let begin = start + self.secs(STAGGER) * i as f64;
                    let e = Easing::OutCubic.apply(progress(now, begin, self.secs(LAYOUT))) as f32;
                    let away = 1.0 - e;
                    let offset = (side.0 * away * vp.width, side.1 * away * vp.height);
                    let tile = self.panel_box(panel.area);
                    let moved = Rect::new(
                        tile.x + offset.0,
                        tile.y + offset.1,
                        tile.width,
                        tile.height,
                    );
                    if away > 0.0 {
                        layer.push(
                            SceneItem::color(BACKGROUND, moved)
                                .shadow(Shadow::soft(40.0, 0.0, 0.7)),
                        );
                    }
                    layer.push(Self::photo_item(&panel.photo, tile, offset, moved));
                }
            }
            change => {
                for (i, panel) in self.panels.iter().enumerate() {
                    let tile = self.panel_box(panel.area);
                    match change {
                        Some(Change::Push {
                            panel: changing,
                            new,
                            side,
                            start,
                        }) if *changing == i => {
                            let e = Easing::InOutCubic.apply(progress(now, *start, self.secs(PUSH)))
                                as f32;
                            let (w, h) = (tile.width, tile.height);
                            let old = (-side.0 * e * w, -side.1 * e * h);
                            let new_offset = (side.0 * (1.0 - e) * w, side.1 * (1.0 - e) * h);
                            layer.push(Self::photo_item(&panel.photo, tile, old, tile));
                            layer.push(Self::photo_item(new, tile, new_offset, tile));
                        }
                        _ => {
                            layer.push(Self::photo_item(&panel.photo, tile, (0.0, 0.0), tile));
                        }
                    }
                }
            }
        }
    }
}

impl Style for SlidingPanels {
    fn id(&self) -> &'static str {
        ID
    }

    fn photo_spec(&self) -> PhotoSpec {
        // A column is as tall as the screen, a row as wide.
        PhotoSpec::SCREEN_CONTAIN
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
    fn areas_tile_the_screen() {
        for n in 1..=3 {
            for direction in [Direction::Columns, Direction::Rows] {
                let areas = panel_areas(n, direction);
                assert_eq!(areas.len(), n);
                let total: f32 = areas.iter().map(|a| a.width * a.height).sum();
                assert!((total - 1.0).abs() < 1e-6);
                let last = areas.last().unwrap();
                assert!((last.right() - 1.0).abs() < 1e-6 && (last.bottom() - 1.0).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn portraits_go_in_columns_panoramas_in_rows() {
        let screen = 16.0 / 9.0;
        assert_eq!(choose_direction(&[0.66, 0.75], screen), Direction::Columns);
        assert_eq!(
            choose_direction(&[0.66, 0.75, 0.5], screen),
            Direction::Columns
        );
        assert_eq!(choose_direction(&[3.5, 4.0], screen), Direction::Rows);
        assert_eq!(choose_direction(&[3.0, 3.0, 4.0], screen), Direction::Rows);
    }

    #[test]
    fn panels_change_and_memory_is_bounded() {
        let mut sim = Sim::new(ID, Viewport::default(), 1.6);
        sim.run(300.0, 1.0 / 20.0);
        assert_eq!(sim.empty_frames, 0);
        assert!(sim.delivered > 60, "{}", sim.delivered);
        // Panels + the old layout + the queue.
        assert!(sim.max_alive <= 3 + 3 + QUEUE + 1, "{}", sim.max_alive);
    }

    #[test]
    fn a_single_photo_fills_the_screen() {
        let mut sim = Sim::new(ID, Viewport::default(), 1.0);
        sim.limit = Some(1);
        sim.run(10.0, 0.1);
        assert_eq!(sim.scene.item_count(), 1);
    }
}
