//! Tunnel: photos come out of a vanishing point in the middle of the
//! screen and fly towards the viewer, spread around the centre, until they
//! leave past the edges. Far photos are small and fogged; the whole tunnel
//! turns slowly and the vanishing point wanders like a camera looking
//! around, so the tunnel bends. Only the photos are drawn, on pure black
//! (OLED screens stay off around them).
//!
//! Photos have rounded corners and no frame.
//!
//! Each photo has a place in 3D: an angle and a distance from the axis, and
//! a depth `z` (in focal lengths) that goes from [`Z_FAR`] to [`Z_GONE`];
//! the screen scale is `1 / z`.

use std::f64::consts::TAU;

use anyhow::Result;
use gtk::gdk;
use rand::RngExt;

use super::common::{jitter, size_by_long_side, PhotoQueue};
use super::{Fit, Photo, PhotoSpec, Scene, SceneItem, Shadow, Style, StyleContext, Viewport};
use crate::saver::easing::{progress, Easing};
use crate::saver::geometry::Rect;
use crate::saver::scene::transform_around;

pub const ID: &str = "tunnel";

/// Seconds a photo takes from the vanishing point to past the viewer
/// (medium speed).
const TRAVEL: f64 = 14.0;
/// Photos in flight at once, on average.
const IN_FLIGHT: usize = 14;
/// Depths (focal lengths): where photos appear, where they start to fade
/// out and where they are gone.
const Z_FAR: f64 = 9.0;
const Z_FADE: f64 = 0.85;
const Z_GONE: f64 = 0.45;
/// Longest side of a photo at depth 1, as a fraction of the screen height.
const SIZE: f32 = 0.34;
/// Distance from the axis at depth 1, as a fraction of the screen height.
const RADIUS: (f32, f32) = (0.28, 0.75);
/// Rounded corners, as a fraction of the photo's longest side.
const CORNER: f32 = 0.035;
/// Most tilt of a photo, degrees.
const TILT: f32 = 10.0;
/// Turn of the whole tunnel, degrees per second (medium speed).
const SPIN: f64 = 3.0;
/// How much of the farthest photos is fog (background colour).
const FOG: f32 = 0.7;
const QUEUE: usize = 2;
const MAX_IN_FLIGHT: usize = IN_FLIGHT * 2;

/// The camera: the vanishing point wanders on a slow Lissajous curve
/// (amplitude as a fraction of the screen size, period in seconds at
/// medium speed), so the tunnel seems to bend left, right, up and down.
const CAMERA_X: (f32, f64) = (0.28, 41.0);
const CAMERA_Y: (f32, f64) = (0.24, 29.0);
/// How fast the bend fades towards the viewer (`< 1`: mid-depth photos
/// already follow the camera a good deal).
const BEND: f64 = 0.6;

/// Pure black, so OLED screens stay off where there are no photos.
const BACKGROUND: gdk::RGBA = gdk::RGBA::BLACK;

#[derive(Debug)]
struct Shot {
    photo: Photo,
    /// Degrees around the axis.
    angle: f32,
    /// Distance from the axis (fraction of the screen height at depth 1).
    radius: f32,
    tilt: f32,
    /// When it was (or would have been) at the vanishing point.
    start: f64,
}

/// Depth at `progress` (`0..=1`) of the flight. Exponential, so the
/// photos grow on screen at a steady rate and the tunnel shows photos of
/// every size at once (linear depth leaves most of them tiny).
fn depth(progress: f64) -> f64 {
    Z_FAR * (Z_GONE / Z_FAR).powf(progress.clamp(0.0, 1.0))
}

/// Opacity at depth `z`: fades in far away and out near the viewer.
fn visibility(z: f64) -> f32 {
    let fade_in = progress(Z_FAR - z, 0.0, Z_FAR * 0.12);
    let fade_out = 1.0 - progress(Z_FADE - z, 0.0, Z_FADE - Z_GONE);
    (Easing::InOutSine.apply(fade_in) * fade_out) as f32
}

/// Where the camera looks at `t` (speed-scaled seconds): the vanishing
/// point's offset from the screen centre, as fractions of the screen size
/// (each within its amplitude).
fn camera(t: f64, phase: (f64, f64)) -> (f32, f32) {
    let x = (TAU * (t / CAMERA_X.1 + phase.0)).sin() as f32;
    let y = (TAU * (t / CAMERA_Y.1 + phase.1)).sin() as f32;
    (CAMERA_X.0 * x, CAMERA_Y.0 * y)
}

/// How much of the camera offset applies at depth `z`: all of it at the
/// far end (the vanishing point moves), little near the viewer, so the
/// tunnel bends instead of sliding as a whole.
fn bend(z: f64) -> f32 {
    ((z - Z_GONE) / (Z_FAR - Z_GONE)).clamp(0.0, 1.0).powf(BEND) as f32
}

pub struct Tunnel {
    viewport: Viewport,
    speed: f64,
    phase: f64,
    shots: Vec<Shot>,
    camera_phase: (f64, f64),
    queue: PhotoQueue,
    /// Progress values for the first photos, so the tunnel starts full.
    prefill: Vec<f64>,
    next_spawn: f64,
    next_angle: f32,
}

pub fn new(ctx: &StyleContext) -> Result<Box<dyn Style>> {
    Ok(Box::new(Tunnel::new(ctx)))
}

impl Tunnel {
    fn new(ctx: &StyleContext) -> Self {
        let mut rng = rand::rng();
        // Spread over the flight, nearest last (popped first: it appears
        // big right away, the far ones follow).
        let mut prefill: Vec<f64> = (0..IN_FLIGHT)
            .map(|i| 0.06 + 0.8 * i as f64 / (IN_FLIGHT - 1) as f64)
            .collect();
        for i in (1..prefill.len()).rev() {
            prefill.swap(i, rng.random_range(0..=i));
        }
        Self {
            viewport: ctx.viewport,
            speed: ctx.speed,
            phase: ctx.phase,
            shots: Vec::with_capacity(MAX_IN_FLIGHT),
            camera_phase: (rng.random_range(0.0..1.0), rng.random_range(0.0..1.0)),
            queue: PhotoQueue::new(QUEUE),
            prefill,
            next_spawn: 0.0,
            next_angle: rng.random_range(0.0..360.0),
        }
    }

    fn travel(&self) -> f64 {
        TRAVEL / self.speed
    }

    fn interval(&self) -> f64 {
        self.travel() / IN_FLIGHT as f64
    }

    fn spawn(&mut self, photo: Photo, now: f64) {
        let mut rng = rand::rng();
        let angle = self.next_angle + jitter(&mut rng, 20.0);
        // Golden angle: consecutive photos land far apart.
        self.next_angle = (self.next_angle + 137.5) % 360.0;
        let start_progress = self.prefill.pop().unwrap_or(0.0);
        self.shots.push(Shot {
            photo,
            angle,
            radius: rng.random_range(RADIUS.0..RADIUS.1),
            tilt: jitter(&mut rng, TILT),
            start: now - start_progress * self.travel(),
        });
        let interval = self.interval() * rng.random_range(0.7..1.3);
        self.next_spawn = now
            + if !self.prefill.is_empty() {
                0.0
            } else if start_progress > 0.0 {
                interval * (0.5 + self.phase)
            } else {
                interval
            };
    }

    /// Screen point of something at `angle` (degrees), `radius` (fraction
    /// of the height at depth 1) and depth `z`, with the camera looking
    /// at `look` (offset of the vanishing point, logical pixels).
    fn project(&self, look: (f32, f32), angle: f32, radius: f32, z: f64) -> (f32, f32) {
        let vp = self.viewport;
        let (cx, cy) = vp.rect().center();
        let k = bend(z);
        let a = angle.to_radians();
        let r = radius * vp.height / z as f32;
        (cx + look.0 * k + a.cos() * r, cy + look.1 * k + a.sin() * r)
    }

    fn draw(&self, now: f64, scene: &mut Scene) {
        let vp = self.viewport;
        let t = now * self.speed;
        let (lx, ly) = camera(t, self.camera_phase);
        let look = (lx * vp.width, ly * vp.height);
        let spin = (SPIN * t) as f32;
        let mut order: Vec<(f64, &Shot)> = self
            .shots
            .iter()
            .map(|s| (depth(progress(now, s.start, self.travel())), s))
            .collect();
        // Far photos first.
        order.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (z, shot) in order {
            let alpha = visibility(z);
            if alpha <= 0.0 {
                continue;
            }
            let scale = (1.0 / z) as f32;
            let long = vp.height * SIZE * scale;
            let (w, h) = size_by_long_side(shot.photo.width() / shot.photo.height(), long);
            let (px, py) = self.project(look, shot.angle + spin, shot.radius, z);
            let rect = Rect::new(px - w / 2.0, py - h / 2.0, w, h);
            // Room for the tilt.
            let reach = long * 0.6;
            if px + reach < 0.0
                || px - reach > vp.width
                || py + reach < 0.0
                || py - reach > vp.height
            {
                continue;
            }
            let transform = transform_around(px, py, |t| t.rotate(shot.tilt));
            let radius = long * CORNER;
            let layer = scene.push_layer(alpha, None);
            layer.push(
                SceneItem::texture(&shot.photo.texture, rect)
                    .transform(transform.clone())
                    .corner_radius(radius)
                    .shadow(Shadow::soft(6.0 + 30.0 * scale, 4.0 + 14.0 * scale, 0.55))
                    .filter(gtk::gsk::ScalingFilter::Trilinear),
            );
            // Far away the photo melts into the background.
            let fog = FOG * ((z - 1.0) / (Z_FAR - 1.0)).clamp(0.0, 1.0) as f32;
            if fog > 0.0 {
                let color =
                    gdk::RGBA::new(BACKGROUND.red(), BACKGROUND.green(), BACKGROUND.blue(), fog);
                layer.push(
                    SceneItem::color(color, rect)
                        .transform(transform)
                        .corner_radius(radius),
                );
            }
        }
    }
}

impl Style for Tunnel {
    fn id(&self) -> &'static str {
        ID
    }

    fn photo_spec(&self) -> PhotoSpec {
        // Photos fade out when their longest side is about SIZE / Z_FADE.
        PhotoSpec {
            fit: Fit::Contain,
            scale: (SIZE / Z_FADE as f32 * 1.1).min(1.0),
        }
    }

    fn photos_needed(&self, _now: f64) -> usize {
        if self.shots.len() >= MAX_IN_FLIGHT {
            0
        } else {
            self.queue.missing()
        }
    }

    fn on_photo(&mut self, photo: Photo, _now: f64) -> Result<()> {
        self.queue.push(photo);
        Ok(())
    }

    fn advance(&mut self, now: f64, scene: &mut Scene) -> Result<()> {
        let travel = self.travel();
        self.shots.retain(|s| now < s.start + travel);
        while now >= self.next_spawn && self.shots.len() < MAX_IN_FLIGHT {
            let flying = |p: &Photo| self.shots.iter().any(|s| s.photo.path == p.path);
            let Some(photo) = self.queue.pop_unlike(flying) else {
                break;
            };
            self.spawn(photo, now);
        }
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
    fn photos_grow_as_they_come_closer() {
        assert!((depth(0.0) - Z_FAR).abs() < 1e-9);
        assert!((depth(1.0) - Z_GONE).abs() < 1e-9);
        assert!(depth(0.3) > depth(0.6));
        // Invisible at both ends, fully visible in between.
        assert_eq!(visibility(Z_FAR), 0.0);
        assert_eq!(visibility(Z_GONE), 0.0);
        assert_eq!(visibility(3.0), 1.0);
        assert!(visibility(0.6) > 0.0 && visibility(0.6) < 1.0);
    }

    #[test]
    fn tunnel_starts_full_and_recycles() {
        let mut sim = Sim::new(ID, Viewport::default(), 1.0);
        sim.run(3.0, 1.0 / 30.0);
        // Only photos: several of them, one layer each.
        assert!(sim.scene.layers.len() > 6, "{}", sim.scene.layers.len());
        assert!(sim.scene.layers.iter().all(|l| l.items.len() <= 2));
        sim.run(300.0, 0.1);
        assert_eq!(sim.empty_frames, 0);
        // One photo per TRAVEL / IN_FLIGHT seconds.
        assert!(sim.delivered > 200, "{}", sim.delivered);
        assert!(sim.max_alive <= MAX_IN_FLIGHT + QUEUE, "{}", sim.max_alive);
        assert!(sim.alive() <= IN_FLIGHT * 3 / 2 + QUEUE, "{}", sim.alive());
    }

    #[test]
    fn camera_wanders_and_bends_the_tunnel() {
        let mut seen = (0.0_f32, 0.0_f32);
        for i in 0..2000 {
            let (x, y) = camera(f64::from(i) * 0.1, (0.3, 0.7));
            assert!(x.abs() <= CAMERA_X.0 + 1e-6 && y.abs() <= CAMERA_Y.0 + 1e-6);
            seen = (seen.0.max(x.abs()), seen.1.max(y.abs()));
        }
        // It really goes around, both ways.
        assert!(seen.0 > CAMERA_X.0 * 0.9 && seen.1 > CAMERA_Y.0 * 0.9);
        // The vanishing point follows the camera; near photos barely do.
        assert_eq!(bend(Z_FAR), 1.0);
        assert_eq!(bend(Z_GONE), 0.0);
        assert!(bend(1.0) < 0.25);
        assert!(bend(3.0) > 0.4);

        let style = Tunnel::new(&StyleContext::new(Viewport::default(), 1.0));
        let look = (200.0, -100.0);
        let far = style.project(look, 0.0, 0.5, Z_FAR);
        let near = style.project(look, 0.0, 0.5, 1.0);
        let still = style.project((0.0, 0.0), 0.0, 0.5, 1.0);
        assert!((far.1 - (540.0 - 100.0)).abs() < 1.0);
        assert!((near.0 - still.0).abs() < 200.0 * 0.25);
    }

    #[test]
    fn small_textures() {
        let style = Tunnel::new(&StyleContext::new(Viewport::default(), 1.0));
        assert!(style.photo_spec().scale <= 0.45);
    }
}
