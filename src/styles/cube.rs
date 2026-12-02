//! Cube: the screen is the front face of a 3D box, like the desktop cube of
//! old GNOME/Compiz setups. Every few seconds the box pulls back a little,
//! turns 90° left, right, up or down, and comes forward again showing new
//! photos on the next face. Photos whose shape does not match the screen
//! share a face with others (as in Classic), so there are no black bars.
//!
//! A face rotating around the vertical axis belongs to a box as deep as the
//! screen is wide (around the horizontal axis, as deep as it is tall), so
//! every face is the size of the screen.

use std::collections::VecDeque;

use anyhow::Result;
use gtk::{gdk, graphene, gsk};
use rand::RngExt;

use super::{Easing, Fit, Photo, PhotoSpec, Scene, SceneItem, Style, StyleContext, Viewport};
use crate::saver::easing::{lerp, progress};
use crate::saver::geometry::{
    inset_tile, pan_zoom_rect, panel_gap, panel_layout, Rect, MAX_PANEL_PHOTOS,
};

pub const ID: &str = "cube";

/// Seconds a face is shown and seconds of a turn (medium speed).
const DISPLAY: f64 = 5.5;
const TURN: f64 = 1.8;
/// How far the box pulls back mid-turn, in screen heights. Enough for the
/// turning box to stay inside the screen: GSK draws a face with a 3D
/// transform wrongly when it crosses the top or bottom of the viewport.
const PULL: f32 = 1.25;
/// Perspective distance, in screen widths.
const PERSPECTIVE: f32 = 1.6;
/// Slow zoom of the photos on a face while it is shown.
const ZOOM: f32 = 1.06;
/// Darkest a face gets when it is edge-on.
const SHADE: f32 = 0.6;
/// The first face waits this long (seconds) for enough photos.
const WAIT_FOR_MORE: f64 = 1.5;
const FADE_IN: f64 = 1.0;

const BACKGROUND: gdk::RGBA = gdk::RGBA::new(0.015, 0.015, 0.03, 1.0);

/// The side the next face comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    Right,
    Left,
    Bottom,
    Top,
}

impl Turn {
    const ALL: [Self; 4] = [Self::Right, Self::Left, Self::Bottom, Self::Top];

    fn horizontal(self) -> bool {
        matches!(self, Self::Right | Self::Left)
    }

    /// Angle (degrees) of the next face on the box, and the box's turn to
    /// bring it to the front is the opposite.
    fn face_angle(self) -> f32 {
        match self {
            Self::Right | Self::Top => 90.0,
            Self::Left | Self::Bottom => -90.0,
        }
    }
}

#[derive(Debug)]
struct Tile {
    photo: Photo,
    /// Fraction of the face.
    area: Rect,
}

#[derive(Debug)]
struct Face {
    tiles: Vec<Tile>,
    /// When it reached the front (its slow zoom starts there).
    shown: f64,
}

#[derive(Debug)]
struct Turning {
    turn: Turn,
    start: f64,
    next: Face,
}

/// Transform of a face of the box, for a `w` × `h` screen.
///
/// `angle` is the face's total angle (its place on the box plus the box's
/// turn, degrees; 0 = facing the viewer), `pull` how far back the box is
/// (logical pixels).
pub fn face_transform(w: f32, h: f32, horizontal: bool, angle: f32, pull: f32) -> gsk::Transform {
    let half_depth = if horizontal { w / 2.0 } else { h / 2.0 };
    let axis = if horizontal {
        graphene::Vec3::y_axis()
    } else {
        graphene::Vec3::x_axis()
    };
    let (cx, cy) = (w / 2.0, h / 2.0);
    gsk::Transform::new()
        .translate(&graphene::Point::new(cx, cy))
        .perspective(w * PERSPECTIVE)
        .translate_3d(&graphene::Point3D::new(0.0, 0.0, -half_depth - pull))
        .rotate_3d(angle, &axis)
        .translate_3d(&graphene::Point3D::new(0.0, 0.0, half_depth))
        .translate(&graphene::Point::new(-cx, -cy))
}

/// How far back the box is at `progress` (`0..=1`) of a turn, for a screen
/// `height` tall. It pulls back much sooner than it turns (the turn is
/// eased), so the box never grows past the screen edges.
fn pull_at(progress: f64, height: f32) -> f32 {
    let p = progress.clamp(0.0, 1.0);
    (std::f64::consts::PI * p).sin().max(0.0).sqrt() as f32 * PULL * height
}

pub struct Cube {
    viewport: Viewport,
    display: f64,
    turn_time: f64,
    phase: f64,
    current: Option<Face>,
    turning: Option<Turning>,
    queued: VecDeque<Photo>,
    first_arrival: Option<f64>,
    turns: u64,
    last_turn: Option<Turn>,
}

pub fn new(ctx: &StyleContext) -> Result<Box<dyn Style>> {
    Ok(Box::new(Cube::new(ctx)))
}

impl Cube {
    fn new(ctx: &StyleContext) -> Self {
        Self {
            viewport: ctx.viewport,
            display: DISPLAY / ctx.speed,
            turn_time: TURN / ctx.speed,
            phase: ctx.phase,
            current: None,
            turning: None,
            queued: VecDeque::new(),
            first_arrival: None,
            turns: 0,
            last_turn: None,
        }
    }

    /// Takes the photos of the next face from the queue (one, or a few
    /// side by side or stacked).
    fn take_face(&mut self, now: f64) -> Face {
        let aspects: Vec<f32> = self
            .queued
            .iter()
            .enumerate()
            .map(|(i, p)| {
                // A photo twice on one face looks broken.
                if self.queued.iter().take(i).any(|q| q.path == p.path) {
                    f32::NAN
                } else {
                    p.width() / p.height()
                }
            })
            .collect();
        let vp = self.viewport.rect();
        let mut tiles = Vec::new();
        if let Some(panel) = panel_layout(&aspects, vp, MAX_PANEL_PHOTOS) {
            let mut order: Vec<(usize, Rect)> =
                panel.photos.iter().copied().zip(panel.rects).collect();
            order.sort_by_key(|entry| std::cmp::Reverse(entry.0));
            for (index, rect) in order {
                if let Some(photo) = self.queued.remove(index) {
                    let area = Rect::new(
                        rect.x / vp.width,
                        rect.y / vp.height,
                        rect.width / vp.width,
                        rect.height / vp.height,
                    );
                    tiles.push(Tile { photo, area });
                }
            }
            tiles.reverse();
        } else if let Some(photo) = self.queued.pop_front() {
            tiles.push(Tile {
                photo,
                area: Rect::from_size(1.0, 1.0),
            });
        }
        Face { tiles, shown: now }
    }

    fn update(&mut self, now: f64) {
        if let Some(turning) = &self.turning {
            if now >= turning.start + self.turn_time {
                let mut done = self.turning.take().expect("checked");
                done.next.shown = now;
                self.current = Some(done.next);
            }
            return;
        }
        let ready = |due: f64| {
            !self.queued.is_empty()
                && now >= due
                && (self.queued.len() >= MAX_PANEL_PHOTOS || now >= due + WAIT_FOR_MORE)
        };
        match &self.current {
            None => {
                if self.first_arrival.is_some_and(ready) {
                    self.current = Some(self.take_face(now));
                }
            }
            Some(face) => {
                let mut display = self.display;
                if self.turns == 0 {
                    // Monitors turn at different moments.
                    display *= 0.5 + self.phase;
                }
                if ready(face.shown + display) {
                    let mut rng = rand::rng();
                    // Never the same way twice in a row.
                    let turn = loop {
                        let t = Turn::ALL[rng.random_range(0..Turn::ALL.len())];
                        if Some(t) != self.last_turn {
                            break t;
                        }
                    };
                    let next = self.take_face(now);
                    self.turning = Some(Turning {
                        turn,
                        start: now,
                        next,
                    });
                    self.last_turn = Some(turn);
                    self.turns += 1;
                }
            }
        }
    }

    /// Pushes the items of `face` seen through `transform`, darkened by
    /// `shade` (`0..=1`).
    fn draw_face(
        &self,
        face: &Face,
        now: f64,
        transform: Option<gsk::Transform>,
        shade: f32,
        opacity: f32,
        scene: &mut Scene,
    ) {
        let vp = self.viewport.rect();
        let layer = scene.push_layer(opacity, Some(gdk::RGBA::BLACK));
        if let Some(transform) = transform {
            layer.set_transform(transform);
        }
        let t = progress(now, face.shown, self.display + self.turn_time) as f32;
        let zoom = lerp(1.0, f64::from(ZOOM), f64::from(t)) as f32;
        let gap = panel_gap(vp.height);
        for tile in &face.tiles {
            let tile_box = inset_tile(
                Rect::new(
                    tile.area.x * vp.width,
                    tile.area.y * vp.height,
                    tile.area.width * vp.width,
                    tile.area.height * vp.height,
                ),
                vp,
                gap,
            );
            let rect = pan_zoom_rect(
                tile.photo.width(),
                tile.photo.height(),
                tile_box,
                zoom,
                0.0,
                0.0,
            );
            layer.push(SceneItem::texture(&tile.photo.texture, rect).clip(tile_box));
        }
        if shade > 0.0 {
            layer.push(SceneItem::color(gdk::RGBA::new(0.0, 0.0, 0.0, shade), vp));
        }
    }
}

impl Style for Cube {
    fn id(&self) -> &'static str {
        ID
    }

    fn photo_spec(&self) -> PhotoSpec {
        PhotoSpec {
            fit: Fit::Contain,
            scale: ZOOM,
        }
    }

    fn photos_needed(&self, _now: f64) -> usize {
        MAX_PANEL_PHOTOS.saturating_sub(self.queued.len())
    }

    fn on_photo(&mut self, photo: Photo, now: f64) -> Result<()> {
        if self.queued.len() < MAX_PANEL_PHOTOS {
            self.queued.push_back(photo);
            self.first_arrival.get_or_insert(now);
        }
        Ok(())
    }

    fn advance(&mut self, now: f64, scene: &mut Scene) -> Result<()> {
        self.update(now);
        scene.clear();
        scene.background = BACKGROUND;
        let Some(current) = &self.current else {
            return Ok(());
        };
        let (w, h) = (self.viewport.width, self.viewport.height);
        let Some(turning) = &self.turning else {
            let fade = Easing::InOutSine.apply(progress(now, current.shown, FADE_IN)) as f32;
            let fade = if self.turns == 0 { fade } else { 1.0 };
            self.draw_face(current, now, None, 0.0, fade, scene);
            return Ok(());
        };
        let p = progress(now, turning.start, self.turn_time);
        let e = Easing::InOutCubic.apply(p) as f32;
        let horizontal = turning.turn.horizontal();
        let place = turning.turn.face_angle();
        // The box turns so that the next face (at `place`) ends in front.
        let spin = -place * e;
        let pull = pull_at(p, h);
        let faces = [(current, spin), (&turning.next, spin + place)];
        // The face turned further away is drawn first.
        let mut order: Vec<_> = faces.iter().collect();
        order.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
        for (face, angle) in order {
            let transform = face_transform(w, h, horizontal, *angle, pull);
            let shade = SHADE * angle.to_radians().sin().abs();
            self.draw_face(face, now, Some(transform), shade, 1.0, scene);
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

    fn project(t: &gsk::Transform, x: f32, y: f32) -> (f32, f32) {
        let v = t
            .to_matrix()
            .transform_vec4(&graphene::Vec4::new(x, y, 0.0, 1.0));
        (v.x() / v.w(), v.y() / v.w())
    }

    #[test]
    fn front_face_fills_the_screen() {
        for horizontal in [true, false] {
            let t = face_transform(1920.0, 1080.0, horizontal, 0.0, 0.0);
            let (x, y) = project(&t, 0.0, 0.0);
            assert!(x.abs() < 0.01 && y.abs() < 0.01, "{x} {y}");
            let (x, y) = project(&t, 1920.0, 1080.0);
            assert!(
                (x - 1920.0).abs() < 0.01 && (y - 1080.0).abs() < 0.01,
                "{x} {y}"
            );
        }
    }

    #[test]
    fn pulled_back_box_looks_smaller() {
        let t = face_transform(1920.0, 1080.0, true, 0.0, 600.0);
        let (x0, _) = project(&t, 0.0, 540.0);
        let (x1, _) = project(&t, 1920.0, 540.0);
        assert!(x0 > 0.0 && x1 < 1920.0 && x1 > x0, "{x0} {x1}");
    }

    #[test]
    fn turning_box_stays_inside_the_screen() {
        let (w, h) = (1920.0f32, 1080.0f32);
        for horizontal in [true, false] {
            for i in 1..100 {
                let p = f64::from(i) / 100.0;
                let e = Easing::InOutCubic.apply(p) as f32;
                let pull = pull_at(p, h);
                for angle in [-90.0 * e, 90.0 - 90.0 * e] {
                    let t = face_transform(w, h, horizontal, angle, pull);
                    for (x, y) in [(0.0, 0.0), (w, 0.0), (0.0, h), (w, h)] {
                        let (px, py) = project(&t, x, y);
                        assert!(
                            (-1.0..=w + 1.0).contains(&px) && (-1.0..=h + 1.0).contains(&py),
                            "horizontal={horizontal} p={p} angle={angle}: ({px}, {py})"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn cube_turns_and_releases_old_faces() {
        let mut sim = Sim::new(ID, Viewport::new(1536.0, 864.0, 1.25), 1.6);
        sim.run(300.0, 1.0 / 30.0);
        assert_eq!(sim.empty_frames, 0);
        // A face every (DISPLAY + TURN) / speed seconds, 1 to 4 photos each.
        assert!(sim.delivered > 80, "{}", sim.delivered);
        // Current face + next face + queue.
        assert!(sim.max_alive <= 3 * MAX_PANEL_PHOTOS, "{}", sim.max_alive);
    }

    #[test]
    fn every_direction_is_used() {
        let mut cube = Cube::new(&StyleContext::new(Viewport::default(), 2.0));
        let mut seen = Vec::new();
        let mut scene = Scene::new();
        let mut now = 0.0;
        let mut next = 0;
        while now < 400.0 {
            for _ in 0..cube.photos_needed(now) {
                cube.on_photo(super::super::common::sim::photo(next), now)
                    .unwrap();
                next += 1;
            }
            cube.advance(now, &mut scene).unwrap();
            if let Some(t) = &cube.turning {
                if seen.last() != Some(&(t.start, t.turn)) {
                    seen.push((t.start, t.turn));
                }
            }
            now += 0.05;
        }
        let turns: Vec<Turn> = seen.iter().map(|s| s.1).collect();
        assert!(turns.windows(2).all(|w| w[0] != w[1]));
        for t in Turn::ALL {
            assert!(turns.contains(&t), "{t:?}");
        }
    }
}
