//! Reflections: a horizontal carousel of photos standing on a dark, glossy
//! floor. Each photo has an upside-down reflection under it that fades out.
//! Every few seconds the row glides one photo to the left; the photo in the
//! middle is larger and brighter than its neighbours.

use std::collections::VecDeque;

use anyhow::Result;
use gtk::gdk;

use super::common::fade_in;
use super::{Easing, Fit, Photo, PhotoSpec, Scene, SceneItem, Style, StyleContext, Viewport};
use crate::saver::easing::{lerp, progress};
use crate::saver::geometry::{fit_rect, Rect};
use crate::saver::scene::{transform_around, FadeMask};

pub const ID: &str = "reflections";

/// Height of the photo in the middle, as a fraction of the screen height.
const HEIGHT: f32 = 0.42;
/// Widest a photo may be (panoramas), as a fraction of the screen width.
const MAX_WIDTH: f32 = 0.6;
/// Size and brightness of the photos next to the middle one.
const SIDE_SCALE: f32 = 0.72;
const SIDE_OPACITY: f32 = 0.5;
/// Where the photos stand, as a fraction of the screen height.
const FLOOR: f32 = 0.62;
/// Space between photos, as a fraction of the screen height.
const GAP: f32 = 0.035;
/// Reflection: starting alpha and how much of the photo it shows.
const REFLECTION_ALPHA: f32 = 0.38;
const REFLECTION_DEPTH: f32 = 0.5;
/// Seconds each photo stays in the middle, and of each glide (medium).
const DISPLAY: f64 = 4.5;
const GLIDE: f64 = 1.4;
/// Photos kept to the right of the middle one, ready to come in.
const AHEAD: usize = 5;
/// Photos kept to the left (they leave the screen, then are dropped).
const BEHIND: usize = 4;
/// At the start, wait this long (or for this many photos) before showing
/// the row, so it appears complete instead of growing photo by photo.
const START_WAIT: f64 = 2.0;
const START_PHOTOS: usize = 3 + AHEAD;
const FADE_IN: f64 = 1.0;

const BACKGROUND: gdk::RGBA = gdk::RGBA::new(0.0, 0.0, 0.0, 1.0);

#[derive(Debug)]
struct Item {
    photo: Photo,
    born: f64,
}

pub struct Reflections {
    viewport: Viewport,
    display: f64,
    glide: f64,
    phase: f64,
    items: VecDeque<Item>,
    /// Index of the photo in the middle (once started).
    focus: Option<usize>,
    first_arrival: Option<f64>,
    /// When the current photo reached the middle.
    settled: f64,
    /// Start of the glide to the next photo.
    gliding: Option<f64>,
    steps: u64,
}

pub fn new(ctx: &StyleContext) -> Result<Box<dyn Style>> {
    Ok(Box::new(Reflections::new(ctx)))
}

/// Centre (x) of every item, for widths `widths`, so that the point at
/// fractional index `focus` (between two items while gliding) sits at
/// `center`.
fn centers(widths: &[f32], gap: f32, focus: f32, center: f32) -> Vec<f32> {
    let mut xs = Vec::with_capacity(widths.len());
    let mut x = 0.0;
    for (i, w) in widths.iter().enumerate() {
        if i > 0 {
            x += widths[i - 1] / 2.0 + gap + w / 2.0;
        }
        xs.push(x);
    }
    if xs.is_empty() {
        return xs;
    }
    let k = (focus.floor().max(0.0) as usize).min(xs.len() - 1);
    let t = focus - k as f32;
    let anchor = match xs.get(k + 1) {
        Some(next) if t > 0.0 => xs[k] + (next - xs[k]) * t,
        _ => xs[k],
    };
    xs.iter().map(|x| x - anchor + center).collect()
}

impl Reflections {
    fn new(ctx: &StyleContext) -> Self {
        Self {
            viewport: ctx.viewport,
            display: DISPLAY / ctx.speed,
            glide: GLIDE / ctx.speed,
            phase: ctx.phase,
            items: VecDeque::new(),
            focus: None,
            first_arrival: None,
            settled: 0.0,
            gliding: None,
            steps: 0,
        }
    }

    /// Photos to the right of the middle one (all of them before starting).
    fn ahead(&self) -> usize {
        match self.focus {
            Some(focus) => self.items.len().saturating_sub(focus + 1),
            None => 0,
        }
    }

    fn wanted(&self) -> usize {
        match self.focus {
            Some(_) => AHEAD,
            None => START_PHOTOS,
        }
    }

    /// Base size (before the side scale) of a photo.
    fn base_size(&self, photo: &Photo) -> (f32, f32) {
        let vp = self.viewport;
        let bounds = Rect::from_size(vp.width * MAX_WIDTH, vp.height * HEIGHT);
        let r = fit_rect(photo.width(), photo.height(), bounds, Fit::Contain);
        (r.width, r.height)
    }

    fn update(&mut self, now: f64) {
        let Some(focus) = self.focus else {
            let Some(first) = self.first_arrival else {
                return;
            };
            if self.items.len() >= START_PHOTOS || now >= first + START_WAIT {
                // Start with a few photos already on the left.
                let focus = self.items.len().saturating_sub(1).min(3);
                self.focus = Some(focus);
                self.settled = now - self.display * (0.5 - self.phase).max(0.0);
                for item in &mut self.items {
                    item.born = now;
                }
            }
            return;
        };
        match self.gliding {
            Some(start) if now >= start + self.glide => {
                self.gliding = None;
                self.focus = Some(focus + 1);
                self.settled = now;
                self.steps += 1;
                self.drop_left();
            }
            None if now >= self.settled + self.display && focus + 1 < self.items.len() => {
                self.gliding = Some(now);
            }
            _ => {}
        }
    }

    /// Forgets the photos that are far to the left (off screen).
    fn drop_left(&mut self) {
        while let Some(focus) = self.focus {
            if focus <= BEHIND {
                break;
            }
            self.items.pop_front();
            self.focus = Some(focus - 1);
        }
    }

    fn focus_position(&self, now: f64) -> f32 {
        let focus = self.focus.unwrap_or(0) as f32;
        match self.gliding {
            Some(start) => {
                focus + Easing::InOutCubic.apply(progress(now, start, self.glide)) as f32
            }
            None => focus,
        }
    }

    fn draw(&self, now: f64, scene: &mut Scene) {
        if self.focus.is_none() {
            return;
        }
        let vp = self.viewport;
        let f = self.focus_position(now);
        let floor = vp.height * FLOOR;
        let closeness = |i: usize| 1.0 - (i as f32 - f).abs().min(1.0);
        let sizes: Vec<(f32, f32)> = self
            .items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let (w, h) = self.base_size(&item.photo);
                let s = lerp(f64::from(SIDE_SCALE), 1.0, f64::from(closeness(i))) as f32;
                (w * s, h * s)
            })
            .collect();
        let widths: Vec<f32> = sizes.iter().map(|s| s.0).collect();
        let xs = centers(&widths, vp.height * GAP, f, vp.width / 2.0);
        let layer = scene.push_layer(1.0, None);
        for (i, item) in self.items.iter().enumerate() {
            let (w, h) = sizes[i];
            let rect = Rect::new(xs[i] - w / 2.0, floor - h, w, h);
            if rect.right() < 0.0 || rect.x > vp.width {
                continue;
            }
            let opacity = lerp(f64::from(SIDE_OPACITY), 1.0, f64::from(closeness(i))) as f32
                * fade_in(now, item.born, FADE_IN);
            layer.push(SceneItem::texture(&item.photo.texture, rect).opacity(opacity));
            // The reflection: the lower part of the photo, mirrored under
            // the floor line (with a hairline gap) and fading out.
            let depth = h * REFLECTION_DEPTH;
            let flip = transform_around(0.0, floor + 1.0, |t| t.scale(1.0, -1.0));
            let shown = Rect::new(rect.x, floor - depth, w, depth);
            layer.push(
                SceneItem::texture(&item.photo.texture, rect)
                    .transform(flip)
                    .clip(shown)
                    .mask(FadeMask::vertical(
                        floor,
                        floor - depth,
                        REFLECTION_ALPHA,
                        0.0,
                    ))
                    .opacity(opacity),
            );
        }
    }
}

impl Style for Reflections {
    fn id(&self) -> &'static str {
        ID
    }

    fn photo_spec(&self) -> PhotoSpec {
        PhotoSpec {
            fit: Fit::Contain,
            scale: HEIGHT + 0.05,
        }
    }

    fn photos_needed(&self, _now: f64) -> usize {
        let have = match self.focus {
            Some(_) => self.ahead(),
            None => self.items.len(),
        };
        self.wanted().saturating_sub(have)
    }

    fn on_photo(&mut self, photo: Photo, now: f64) -> Result<()> {
        let have = match self.focus {
            Some(_) => self.ahead(),
            None => self.items.len(),
        };
        if have < self.wanted() + 1 {
            self.items.push_back(Item { photo, born: now });
            self.first_arrival.get_or_insert(now);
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
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::common::sim::Sim;
    use super::*;

    #[test]
    fn centers_follow_the_focus() {
        let widths = [100.0, 200.0, 100.0];
        let xs = centers(&widths, 10.0, 1.0, 500.0);
        assert_eq!(xs, vec![340.0, 500.0, 660.0]);
        // Half-way between items 1 and 2.
        let xs = centers(&widths, 10.0, 1.5, 500.0);
        assert_eq!(xs[1], 420.0);
        assert_eq!(xs[2], 580.0);
        assert!(centers(&[], 10.0, 0.0, 0.0).is_empty());
    }

    #[test]
    fn carousel_moves_and_drops_old_photos() {
        let mut sim = Sim::new(ID, Viewport::default(), 1.0);
        sim.run(240.0, 1.0 / 20.0);
        assert_eq!(sim.empty_frames, 0);
        // About one step every DISPLAY + GLIDE seconds.
        assert!(sim.delivered > 30, "{}", sim.delivered);
        let bound = BEHIND + 1 + AHEAD + 1;
        assert!(sim.max_alive <= bound, "{} > {bound}", sim.max_alive);
    }

    #[test]
    fn starts_with_few_photos() {
        let mut sim = Sim::new(ID, Viewport::default(), 1.0);
        sim.limit = Some(1);
        sim.run(5.0, 0.1);
        // One photo plus its reflection, and it never glides away.
        assert_eq!(sim.scene.item_count(), 2);
    }
}
