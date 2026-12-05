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
/// transform wrongly when it crosses the edge of the viewport.
const PULL: f32 = 1.25;
/// Fraction of a turn the box takes to pull back (and to come forward at
/// the end). It is pulled back long before the turn gets going.
const PULL_TIME: f64 = 0.35;
/// Perspective distance, in screen widths.
const PERSPECTIVE: f32 = 1.6;
/// Slow zoom of the photos on a face while it is shown.
const ZOOM: f32 = 1.06;
/// Darkest a face gets when it is edge-on.
const SHADE: f32 = 0.6;
/// The first face waits this long (seconds) for enough photos.
const WAIT_FOR_MORE: f64 = 1.5;
const FADE_IN: f64 = 1.0;

/// Some faces are shown on a floating box instead of full screen: it stays
/// pulled back (screen heights), tilted to show its lid, and rocks slowly.
const FLOAT_CHANCE: f64 = 0.35;
const FLOAT_PULL: f32 = 2.2;
/// Photos on the other sides of a floating box: the two sides its rocking
/// shows, and its lid.
const SIDE_PHOTOS: usize = 3;
/// Seconds the face that just left the front takes to fade into the side
/// photo of the floating box now on that side (instead of being swapped).
const SWAP: f64 = 2.0;
/// Tilt (degrees) towards the lid, and the rocking around the turn axis.
const TILT: f32 = 26.0;
const SWAY: f32 = 20.0;
/// Shift of the tilted box (fraction of the screen) at full tilt.
const SHIFT: f32 = 0.06;
/// Seconds of one rocking swing (tilt and sway, out of step).
const TILT_PERIOD: f64 = 11.0;
const SWAY_PERIOD: f64 = 7.0;

/// Pure black, so OLED screens stay off where there are no photos.
const BACKGROUND: gdk::RGBA = gdk::RGBA::BLACK;
/// Every other frame the background is this one instead, which looks the
/// same (it rounds to the same 8-bit colour). GTK only repaints what
/// changed between frames, and it underestimates where a box in
/// perspective was and is: parts of the screen kept stale or black for a
/// frame, which blinked. A background that always changes makes GTK
/// repaint the whole screen.
const BACKGROUND_ALT: gdk::RGBA = gdk::RGBA::new(0.0, 0.0, 0.001, 1.0);
/// Colour of the box faces with no photos (lids, back).
const MATERIAL: gdk::RGBA = gdk::RGBA::new(0.11, 0.11, 0.13, 1.0);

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
    /// When its photos were taken (its slow zoom starts there).
    born: f64,
    /// When it reached the front.
    shown: f64,
    /// Axis of the box it is on (that of the turn that brought it).
    horizontal: bool,
    /// Shown on a floating box (see [`FLOAT_CHANCE`]).
    floating: bool,
    /// Which lid the floating box shows (`1` or `-1`).
    tilt_sign: f32,
    /// Photos on the other sides of a floating box (see [`Holds::Spare`]),
    /// each its own.
    side_photos: Vec<Photo>,
}

impl Face {
    /// How far back (screen heights) the box rests while this face is shown.
    fn rest(&self) -> f32 {
        if self.floating {
            FLOAT_PULL
        } else {
            0.0
        }
    }
}

/// The face that just left the front, on the side of the box it turned to.
#[derive(Debug)]
struct Left {
    face: Face,
    /// Its place on the box, seen from the new front.
    place: f32,
    /// When it left.
    since: f64,
}

#[derive(Debug)]
struct Turning {
    turn: Turn,
    start: f64,
    next: Face,
}

/// Where the box is in a frame, for a `w` × `h` screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    /// Turns around the vertical axis (else the horizontal one). A box
    /// turning around the vertical axis is as deep as the screen is wide,
    /// around the horizontal one as deep as it is tall, so every face it
    /// turns through is the size of the screen.
    pub horizontal: bool,
    /// Turn of the box around its axis (degrees; 0 = front face ahead).
    pub spin: f32,
    /// Turn around the other axis (degrees), which shows a lid.
    pub tilt: f32,
    /// How far back the box is (logical pixels).
    pub pull: f32,
    /// Shift of the box away from the lid it shows (logical pixels), so
    /// the whole box stays centred.
    pub shift: f32,
}

/// One side of the box as drawn: its transform and size (logical pixels).
#[derive(Debug, Clone)]
pub struct Side {
    pub transform: gsk::Transform,
    pub width: f32,
    pub height: f32,
    /// Cosine of the angle between the side and the screen.
    pub facing: f32,
}

impl Pose {
    pub fn front(horizontal: bool) -> Self {
        Self {
            horizontal,
            spin: 0.0,
            tilt: 0.0,
            pull: 0.0,
            shift: 0.0,
        }
    }

    fn axes(&self) -> (graphene::Vec3, graphene::Vec3) {
        if self.horizontal {
            (graphene::Vec3::y_axis(), graphene::Vec3::x_axis())
        } else {
            (graphene::Vec3::x_axis(), graphene::Vec3::y_axis())
        }
    }

    fn half_depth(&self, w: f32, h: f32) -> f32 {
        if self.horizontal {
            w / 2.0
        } else {
            h / 2.0
        }
    }

    /// Transform to the box's centre, turned.
    fn centre(&self, w: f32, h: f32) -> gsk::Transform {
        let (axis, other) = self.axes();
        let (sx, sy) = if self.horizontal {
            (0.0, self.shift)
        } else {
            (self.shift, 0.0)
        };
        gsk::Transform::new()
            .translate(&graphene::Point::new(w / 2.0 + sx, h / 2.0 + sy))
            .perspective(w * PERSPECTIVE)
            .translate_3d(&graphene::Point3D::new(
                0.0,
                0.0,
                -self.half_depth(w, h) - self.pull,
            ))
            .rotate_3d(self.tilt, &other)
            .rotate_3d(self.spin, &axis)
    }

    /// The face at `place` degrees around the box's axis (0 = front).
    pub fn ring_face(&self, w: f32, h: f32, place: f32) -> Side {
        let (axis, _) = self.axes();
        let transform = self
            .centre(w, h)
            .rotate_3d(place, &axis)
            .translate_3d(&graphene::Point3D::new(0.0, 0.0, self.half_depth(w, h)))
            .translate(&graphene::Point::new(-w / 2.0, -h / 2.0));
        let facing = (self.spin + place).to_radians().cos() * self.tilt.to_radians().cos();
        Side {
            transform,
            width: w,
            height: h,
            facing,
        }
    }

    /// The lid at the end of the box's axis on `side` (`1` or `-1`): top
    /// and bottom when it turns around the vertical axis, else left and
    /// right.
    pub fn lid(&self, w: f32, h: f32, side: f32) -> Side {
        let d = self.half_depth(w, h);
        let (_, other) = self.axes();
        let centre = self.centre(w, h);
        let (transform, width, height) = if self.horizontal {
            let t = centre
                .translate_3d(&graphene::Point3D::new(0.0, side * h / 2.0, 0.0))
                .rotate_3d(-side * 90.0, &other)
                .translate(&graphene::Point::new(-w / 2.0, -d));
            (t, w, 2.0 * d)
        } else {
            let t = centre
                .translate_3d(&graphene::Point3D::new(side * w / 2.0, 0.0, 0.0))
                .rotate_3d(side * 90.0, &other)
                .translate(&graphene::Point::new(-d, -h / 2.0));
            (t, 2.0 * d, h)
        };
        let facing = self.tilt.to_radians().sin().abs();
        Side {
            transform,
            width,
            height,
            facing,
        }
    }
}

/// Projects `(x, y)` of a flat item through `t`.
fn project(t: &gsk::Transform, x: f32, y: f32) -> (f32, f32) {
    let v = t
        .to_matrix()
        .transform_vec4(&graphene::Vec4::new(x, y, 0.0, 1.0));
    (v.x() / v.w(), v.y() / v.w())
}

/// Corners of `side` on screen, clockwise when it faces the viewer.
fn corners(side: &Side) -> [(f32, f32); 4] {
    let (w, h) = (side.width, side.height);
    [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)].map(|(x, y)| project(&side.transform, x, y))
}

/// Whether `side` faces the viewer (sides facing away are hidden behind
/// the others).
fn faces_viewer(side: &Side) -> bool {
    let c = corners(side);
    let mut area = 0.0;
    for i in 0..4 {
        let (a, b) = (c[i], c[(i + 1) % 4]);
        area += a.0 * b.1 - b.0 * a.1;
    }
    area > 1.0
}

/// Pull-back envelope at `progress` (`0..=1`) of a turn: smooth at both
/// ends, and full long before the turn (eased) gets going.
fn pull_envelope(progress: f64) -> f32 {
    let p = progress.clamp(0.0, 1.0);
    let rise = Easing::InOutSine.apply((p / PULL_TIME).min(1.0));
    let fall = Easing::InOutSine.apply(((1.0 - p) / PULL_TIME).min(1.0));
    (rise * fall) as f32
}

/// How far back the box is (logical pixels) at `progress` of a turn from a
/// face resting `from` back to one resting `to` back (screen heights), on a
/// screen `height` tall.
fn pull_at(progress: f64, height: f32, from: f32, to: f32) -> f32 {
    let rest = lerp(
        f64::from(from),
        f64::from(to),
        Easing::InOutSine.apply(progress),
    ) as f32;
    let peak = PULL.max(from).max(to);
    (rest + (peak - rest) * pull_envelope(progress)) * height
}

/// How much a floating box rocks at `progress` of the turn that brings its
/// face: only once the turn is past halfway (a tilted box mid-turn would
/// not fit on the screen).
fn arrival_rock(progress: f64) -> f32 {
    Easing::InOutSine.apply(((progress - 0.5) * 2.0).clamp(0.0, 1.0)) as f32
}

/// How much a floating box still rocks at `progress` of the turn that
/// takes its face away: it straightens during the first half of the turn
/// (not before it, which looked like the photo being put right).
fn departure_rock(progress: f64) -> f32 {
    1.0 - Easing::InOutSine.apply((progress * 2.0).clamp(0.0, 1.0)) as f32
}

/// Shift (logical pixels) of a box tilted `tilt` degrees, away from the
/// lid it shows.
fn shift_for(tilt: f32, horizontal: bool, viewport: Viewport) -> f32 {
    let size = if horizontal {
        viewport.height
    } else {
        viewport.width
    };
    tilt / TILT * SHIFT * size
}

/// Rocking of a floating box at `now`: (tilt, sway) in degrees, for a full
/// amount; `tilt_sign` picks the lid.
fn rocking(now: f64, tilt_sign: f32) -> (f32, f32) {
    use std::f64::consts::TAU;
    let tilt = 0.7 + 0.3 * (TAU * now / TILT_PERIOD).sin();
    let sway = (TAU * now / SWAY_PERIOD + 1.0).sin();
    (tilt_sign * TILT * tilt as f32, SWAY * sway as f32)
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
    /// Flips every frame (see [`BACKGROUND_ALT`]).
    odd_frame: bool,
    left: Option<Left>,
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
            odd_frame: false,
            left: None,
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
        Face {
            tiles,
            born: now,
            shown: now,
            horizontal: true,
            floating: false,
            tilt_sign: 1.0,
            side_photos: Vec::new(),
        }
    }

    /// Seconds `face` stays in front before the next turn.
    fn display_of(&self) -> f64 {
        if self.turns <= 1 {
            // Monitors turn at different moments.
            self.display * (0.5 + self.phase)
        } else {
            self.display
        }
    }

    fn update(&mut self, now: f64) {
        if self.left.as_ref().is_some_and(|l| now >= l.since + SWAP) {
            self.left = None;
        }
        if let Some(turning) = &self.turning {
            if now >= turning.start + self.turn_time {
                let mut done = self.turning.take().expect("checked");
                done.next.shown = now;
                let place = -done.turn.face_angle();
                self.left = self.current.replace(done.next).map(|face| Left {
                    face,
                    place,
                    since: now,
                });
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
                    self.turns = 1;
                }
            }
            Some(face) => {
                let floated = face.floating;
                if ready(face.shown + self.display_of()) {
                    let mut rng = rand::rng();
                    let turn = loop {
                        let t = Turn::ALL[rng.random_range(0..Turn::ALL.len())];
                        // Never the same way twice in a row, and a floating
                        // box around the axis it rocks on, so it can
                        // straighten while it turns.
                        if Some(t) != self.last_turn
                            && (!floated || t.horizontal() == face.horizontal)
                        {
                            break t;
                        }
                    };
                    let mut next = self.take_face(now);
                    next.horizontal = turn.horizontal();
                    // Never two floating faces in a row.
                    next.floating = !floated && rng.random_bool(FLOAT_CHANCE);
                    next.tilt_sign = if rng.random_bool(0.5) { 1.0 } else { -1.0 };
                    if next.floating {
                        let spare = SIDE_PHOTOS.min(self.queued.len());
                        next.side_photos = self.queued.drain(..spare).collect();
                    }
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

    /// Where the box is at `now`.
    fn pose(&self, current: &Face, now: f64) -> Pose {
        let h = self.viewport.height;
        if let Some(turning) = &self.turning {
            let p = progress(now, turning.start, self.turn_time);
            let next = &turning.next;
            // Only one of them floats: the box starts rocking as it arrives,
            // or keeps rocking until halfway through the turn.
            let (rock, sign) = if next.floating {
                (arrival_rock(p), next.tilt_sign)
            } else if current.floating {
                (departure_rock(p), current.tilt_sign)
            } else {
                (0.0, 1.0)
            };
            let (tilt, sway) = rocking(now, sign);
            let e = Easing::InOutCubic.apply(p) as f32;
            Pose {
                horizontal: turning.turn.horizontal(),
                // The box turns so that the next face ends in front.
                spin: -turning.turn.face_angle() * e + sway * rock,
                tilt: tilt * rock,
                pull: pull_at(p, h, current.rest(), next.rest()),
                shift: shift_for(tilt * rock, turning.turn.horizontal(), self.viewport),
            }
        } else {
            let rock = if current.floating { 1.0 } else { 0.0 };
            let (tilt, sway) = rocking(now, current.tilt_sign);
            Pose {
                horizontal: current.horizontal,
                spin: sway * rock,
                tilt: tilt * rock,
                pull: current.rest() * h,
                shift: shift_for(tilt * rock, current.horizontal, self.viewport),
            }
        }
    }

    /// Draws the photos waiting to be shown (queued, and the side photos)
    /// invisibly under everything: they wait several seconds, and GSK
    /// would otherwise drop them from the GPU and upload them again on the
    /// frame they appear, which stutters.
    fn keep_warm(&self, current: &Face, scene: &mut Scene) {
        let next = self.turning.as_ref().map(|t| &t.next);
        let waiting = self
            .queued
            .iter()
            .chain(&current.side_photos)
            .chain(next.into_iter().flat_map(|n| &n.side_photos))
            .chain(next.iter().flat_map(|n| n.tiles.iter().map(|t| &t.photo)));
        let layer = scene.push_layer(1.0, None);
        let pixel = Rect::from_size(1.0, 1.0);
        for photo in waiting {
            layer.push(SceneItem::texture(&photo.texture, pixel).opacity(0.01));
        }
    }

    /// Slow zoom of the photos of `face` at `now`: from when its photos were
    /// taken, so it does not jump when the face reaches the front.
    fn zoom_of(&self, face: &Face, now: f64) -> f32 {
        let life = self.display + 2.0 * self.turn_time;
        lerp(1.0, f64::from(ZOOM), progress(now, face.born, life)) as f32
    }

    /// Pushes the side of the box holding `face`, or else `side_photo`
    /// (or plain material).
    fn draw_side(
        &self,
        side: &Side,
        face: Option<&Face>,
        side_photo: Option<&Photo>,
        now: f64,
        opacity: f32,
        scene: &mut Scene,
    ) {
        let vp = self.viewport.rect();
        let area = Rect::from_size(side.width, side.height);
        let fill = if face.is_some() {
            gdk::RGBA::BLACK
        } else {
            MATERIAL
        };
        let layer = scene.push_layer(opacity, None);
        layer.set_transform(side.transform.clone());
        layer.push(SceneItem::color(fill, area));
        if let (None, Some(photo)) = (face, side_photo) {
            let rect = pan_zoom_rect(photo.width(), photo.height(), area, 1.0, 0.0, 0.0);
            layer.push(SceneItem::texture(&photo.texture, rect).clip(area));
        }
        if let Some(face) = face {
            let zoom = self.zoom_of(face, now);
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
        }
        // Darker the more it turns away (gently, so a face slightly turned
        // keeps its colours).
        let shade = SHADE * (1.0 - side.facing).clamp(0.0, 1.0).sqrt();
        if shade > 0.01 {
            layer.push(SceneItem::color(gdk::RGBA::new(0.0, 0.0, 0.0, shade), area));
        }
    }
}

/// What a side of the box holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holds {
    /// The face in front.
    Current,
    /// The face the box is turning to.
    Next,
    /// Side photo number `n` of a floating box (or plain material). Sides
    /// seen at the same time never share a number.
    Spare(usize),
}

/// The sides of the box seen in `pose`, with what each holds.
pub fn visible_sides(pose: &Pose, w: f32, h: f32, next_place: Option<f32>) -> Vec<(Side, Holds)> {
    let mut sides = Vec::with_capacity(3);
    for place in [0.0f32, 90.0, 180.0, -90.0] {
        let side = pose.ring_face(w, h, place);
        if faces_viewer(&side) {
            let holds = if place == 0.0 {
                Holds::Current
            } else if next_place == Some(place) {
                Holds::Next
            } else if place == 90.0 {
                Holds::Spare(0)
            } else if place == -90.0 {
                Holds::Spare(1)
            } else {
                // The back shows only mid-turn, next to the side bringing
                // the next face: it takes that side's photo.
                Holds::Spare(usize::from(next_place == Some(-90.0)))
            };
            sides.push((side, holds));
        }
    }
    for end in [1.0f32, -1.0] {
        let side = pose.lid(w, h, end);
        if faces_viewer(&side) {
            // Only one lid shows at a time.
            sides.push((side, Holds::Spare(2)));
        }
    }
    sides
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
        self.odd_frame = !self.odd_frame;
        scene.background = if self.odd_frame {
            BACKGROUND_ALT
        } else {
            BACKGROUND
        };
        let Some(current) = &self.current else {
            return Ok(());
        };
        self.keep_warm(current, scene);
        let (w, h) = (self.viewport.width, self.viewport.height);
        let pose = self.pose(current, now);
        let fade = if self.turns <= 1 && self.turning.is_none() {
            Easing::InOutSine.apply(progress(now, current.shown, FADE_IN)) as f32
        } else {
            1.0
        };
        if pose == Pose::front(pose.horizontal) {
            // Flat on the screen: no 3D transform at all.
            let side = Side {
                transform: gsk::Transform::new(),
                width: w,
                height: h,
                facing: 1.0,
            };
            self.draw_side(&side, Some(current), None, now, fade, scene);
            return Ok(());
        }
        let next = self.turning.as_ref().map(|t| &t.next);
        let side_photos = if current.side_photos.is_empty() {
            next.map_or(&[][..], |n| &n.side_photos[..])
        } else {
            &current.side_photos[..]
        };
        let next_place = self.turning.as_ref().map(|t| t.turn.face_angle());
        for (side, holds) in visible_sides(&pose, w, h, next_place) {
            let (face, side_photo) = match holds {
                Holds::Current => (Some(current), None),
                Holds::Next => (next, None),
                Holds::Spare(n) => (
                    None,
                    (!side_photos.is_empty()).then(|| &side_photos[n % side_photos.len()]),
                ),
            };
            self.draw_side(&side, face, side_photo, now, fade, scene);
        }
        // The face that just left fades into the side photo under it.
        if let (Some(left), None) = (&self.left, &self.turning) {
            let side = pose.ring_face(w, h, left.place);
            if faces_viewer(&side) {
                let gone = Easing::InOutSine.apply(progress(now, left.since, SWAP)) as f32;
                self.draw_side(
                    &side,
                    Some(&left.face),
                    None,
                    now,
                    fade * (1.0 - gone),
                    scene,
                );
            }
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

    const W: f32 = 1920.0;
    /// Margin (screen heights) a tilted box keeps from the screen edges.
    const MARGIN: f32 = 0.03;
    const H: f32 = 1080.0;

    #[test]
    fn front_face_fills_the_screen() {
        for horizontal in [true, false] {
            let side = Pose::front(horizontal).ring_face(W, H, 0.0);
            let c = corners(&side);
            assert!(c[0].0.abs() < 0.01 && c[0].1.abs() < 0.01, "{c:?}");
            assert!(
                (c[2].0 - W).abs() < 0.01 && (c[2].1 - H).abs() < 0.01,
                "{c:?}"
            );
            assert!(faces_viewer(&side));
        }
    }

    #[test]
    fn pulled_back_box_looks_smaller() {
        let pose = Pose {
            pull: 600.0,
            ..Pose::front(true)
        };
        let c = corners(&pose.ring_face(W, H, 0.0));
        assert!(c[0].0 > 0.0 && c[1].0 < W && c[1].0 > c[0].0, "{c:?}");
    }

    #[test]
    fn only_the_sides_towards_the_viewer_are_drawn() {
        for horizontal in [true, false] {
            // Straight on: just the front.
            let sides = visible_sides(&Pose::front(horizontal), W, H, None);
            assert_eq!(sides.len(), 1);
            assert_eq!(sides[0].1, Holds::Current);
            // Mid-turn and tilted: two ring faces and one lid.
            let pose = Pose {
                horizontal,
                spin: -45.0,
                tilt: 15.0,
                pull: H,
                shift: 0.0,
            };
            let sides = visible_sides(&pose, W, H, Some(90.0));
            let holds: Vec<_> = sides.iter().map(|s| s.1).collect();
            assert_eq!(
                holds,
                [Holds::Current, Holds::Next, Holds::Spare(2)],
                "horizontal={horizontal}"
            );
        }
    }

    #[test]
    fn the_lid_shown_is_outside_the_front_face() {
        for horizontal in [true, false] {
            for tilt in [-15.0, 15.0] {
                let pose = Pose {
                    horizontal,
                    spin: 0.0,
                    tilt,
                    pull: H,
                    shift: 0.0,
                };
                let front = corners(&pose.ring_face(W, H, 0.0));
                let sides = visible_sides(&pose, W, H, None);
                assert_eq!(sides.len(), 2, "horizontal={horizontal} tilt={tilt}");
                let lid = corners(&sides[1].0);
                let centre = lid
                    .iter()
                    .fold((0.0, 0.0), |a, c| (a.0 + c.0 / 4.0, a.1 + c.1 / 4.0));
                let (lo, hi) = if horizontal {
                    (front[0].1.min(front[1].1), front[2].1.max(front[3].1))
                } else {
                    (front[0].0.min(front[3].0), front[1].0.max(front[2].0))
                };
                let along = if horizontal { centre.1 } else { centre.0 };
                assert!(
                    along < lo || along > hi,
                    "horizontal={horizontal} tilt={tilt}: {along} in {lo}..{hi}"
                );
            }
        }
    }

    #[test]
    fn turning_box_stays_inside_the_screen() {
        // Every turn (resting full screen or floating at either end), with
        // the floating box rocked as far as it goes.
        for horizontal in [true, false] {
            for (from, to) in [(0.0, 0.0), (0.0, FLOAT_PULL), (FLOAT_PULL, 0.0)] {
                for i in 0..=100 {
                    let p = f64::from(i) / 100.0;
                    let e = Easing::InOutCubic.apply(p) as f32;
                    let rock = if to > 0.0 {
                        arrival_rock(p)
                    } else if from > 0.0 {
                        departure_rock(p)
                    } else {
                        0.0
                    };
                    for (tilt, sway) in [
                        (0.0, 0.0),
                        (TILT, SWAY),
                        (-TILT, -SWAY),
                        (TILT, -SWAY),
                        (-TILT, SWAY),
                    ] {
                        let pose = Pose {
                            horizontal,
                            spin: -90.0 * e + sway * rock,
                            tilt: tilt * rock,
                            pull: pull_at(p, H, from, to),
                            shift: shift_for(tilt * rock, horizontal, Viewport::new(W, H, 1.0)),
                        };
                        // A tilted box keeps clear of the edges: GSK draws it
                        // wrongly even when it only touches them.
                        let margin = if pose.tilt == 0.0 { -1.0 } else { MARGIN * H };
                        for (side, _) in visible_sides(&pose, W, H, Some(90.0)) {
                            for (x, y) in corners(&side) {
                                assert!(
                                    (margin..=W - margin).contains(&x)
                                        && (margin..=H - margin).contains(&y),
                                    "horizontal={horizontal} {from}->{to} p={p} tilt={tilt}: ({x}, {y})"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn pull_starts_and_ends_smoothly() {
        let h = 1000.0;
        assert_eq!(pull_at(0.0, h, 0.0, 0.0), 0.0);
        assert_eq!(pull_at(1.0, h, 0.0, FLOAT_PULL), FLOAT_PULL * h);
        // No jump in the first or last frame of a turn at 60 fps.
        let frame = 1.0 / (60.0 * TURN);
        for (from, to) in [(0.0, 0.0), (0.0, FLOAT_PULL), (FLOAT_PULL, 0.0)] {
            let start = (pull_at(frame, h, from, to) - pull_at(0.0, h, from, to)).abs();
            let end = (pull_at(1.0, h, from, to) - pull_at(1.0 - frame, h, from, to)).abs();
            assert!(start < 0.01 * h && end < 0.01 * h, "{start} {end}");
        }
        // Fully back mid-turn.
        assert!((pull_at(0.5, h, 0.0, 0.0) - PULL * h).abs() < 0.01);
    }

    #[test]
    fn zoom_does_not_jump_when_a_face_reaches_the_front() {
        let mut cube = Cube::new(&StyleContext::new(Viewport::default(), 1.0));
        let mut scene = Scene::new();
        let (mut now, mut next, mut checked) = (0.0, 0, 0);
        let mut arriving = None;
        while now < 120.0 {
            for _ in 0..cube.photos_needed(now) {
                cube.on_photo(super::super::common::sim::photo(next), now)
                    .unwrap();
                next += 1;
            }
            cube.advance(now, &mut scene).unwrap();
            match (&cube.turning, arriving) {
                (Some(t), _) => arriving = Some(cube.zoom_of(&t.next, now)),
                (None, Some(before)) => {
                    let after = cube.zoom_of(cube.current.as_ref().unwrap(), now);
                    assert!((after - before).abs() < 0.001, "{before} -> {after}");
                    assert!(after > 1.0);
                    arriving = None;
                    checked += 1;
                }
                (None, None) => {}
            }
            now += 1.0 / 60.0;
        }
        assert!(checked > 5, "{checked}");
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
    fn background_changes_every_frame_but_looks_the_same() {
        let mut sim = Sim::new(ID, Viewport::new(1536.0, 864.0, 1.25), 1.0);
        let mut last = None;
        for _ in 0..600 {
            sim.frame();
            sim.now += 1.0 / 60.0;
            let bg = sim.scene.background;
            if let Some(prev) = last {
                // Different for GTK, so it repaints the whole screen…
                assert_ne!(bg, prev);
            }
            last = Some(bg);
        }
        // …but the same 8-bit colour on screen.
        let to_8bit =
            |c: gdk::RGBA| [c.red(), c.green(), c.blue()].map(|v| (v * 255.0).round() as u8);
        assert_eq!(to_8bit(BACKGROUND), to_8bit(BACKGROUND_ALT));
    }

    #[test]
    fn sides_seen_together_show_different_photos() {
        for horizontal in [true, false] {
            for next_place in [None, Some(90.0), Some(-90.0)] {
                let to = next_place.map_or(0.0, |p: f32| -p);
                for i in 0..=40 {
                    let turned = to * i as f32 / 40.0;
                    for sway in [-SWAY, 0.0, SWAY] {
                        for tilt in [-TILT, 0.0, TILT] {
                            let pose = Pose {
                                horizontal,
                                spin: turned + sway,
                                tilt,
                                pull: FLOAT_PULL * H,
                                shift: 0.0,
                            };
                            let spare: Vec<_> = visible_sides(&pose, W, H, next_place)
                                .into_iter()
                                .filter_map(|(_, holds)| match holds {
                                    Holds::Spare(n) => Some(n),
                                    _ => None,
                                })
                                .collect();
                            let mut unique = spare.clone();
                            unique.sort_unstable();
                            unique.dedup();
                            assert_eq!(unique.len(), spare.len(), "{pose:?}: {spare:?}");
                            assert!(spare.iter().all(|&n| n < SIDE_PHOTOS));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn face_that_left_stays_where_it_was() {
        for turn in Turn::ALL {
            let horizontal = turn.horizontal();
            let pull = FLOAT_PULL * H;
            // Last frame of the turn: the old face is still the front.
            let before = Pose {
                horizontal,
                spin: -turn.face_angle(),
                tilt: 0.0,
                pull,
                shift: 0.0,
            };
            // First frame after it: the old face is on its side.
            let after = Pose {
                spin: 0.0,
                ..before
            };
            let was = corners(&before.ring_face(W, H, 0.0));
            let is = corners(&after.ring_face(W, H, -turn.face_angle()));
            for (a, b) in was.iter().zip(&is) {
                assert!(
                    (a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 0.5,
                    "{turn:?}: {was:?} vs {is:?}"
                );
            }
        }
    }

    #[test]
    fn floating_box_rocks_until_it_turns_and_straightens_while_turning() {
        // Rocking fully when the turn starts (as while shown: no jump)…
        assert_eq!(departure_rock(0.0), 1.0);
        // …and straight by halfway, when the next face shows.
        assert_eq!(departure_rock(0.5), 0.0);
        let mut last = 1.0;
        for i in 0..=100 {
            let rock = departure_rock(f64::from(i) / 100.0);
            assert!(rock <= last);
            last = rock;
        }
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
