//! Per-monitor engine: feeds photos from the shared [`Playlist`] through the
//! [`Loader`] to a [`StyleRunner`], and redraws the canvas every frame.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use gtk::gdk;
use gtk::prelude::*;

use super::canvas::SaverCanvas;
use super::easing::{lerp, progress, Easing};
use super::playlist::Playlist;
use super::scene::Layer;
use super::scene::Viewport;
use crate::loader::{LoadRequest, Loader};
use crate::styles::{Photo, StyleContext, StyleRunner};

/// Photos loaded ahead of the one the style asked for.
pub const PREFETCH: usize = 2;
/// Upper bound of requests started in a single frame.
const MAX_REQUESTS_PER_FRAME: usize = 4;
/// Seconds of the fade in from the desktop when the screensaver starts.
pub const FADE_IN: f64 = 0.8;

/// Global opacity animation of the canvas.
#[derive(Debug, Clone, Copy)]
struct Fade {
    from: f32,
    to: f32,
    /// Start time; `None` = starts at the next frame.
    start: Option<f64>,
    duration: f64,
}

impl Fade {
    fn value(&mut self, now: f64) -> f32 {
        let start = *self.start.get_or_insert(now);
        let t = Easing::InOutSine.apply(progress(now, start, self.duration));
        lerp(f64::from(self.from), f64::from(self.to), t) as f32
    }
}

type Arrival = Result<Photo, Arc<Path>>;

/// Frame pacing, logged at debug level every few seconds
/// (`RUST_LOG=yourscreensaver=debug`).
#[derive(Debug, Default)]
struct FrameStats {
    window_start: Option<i64>,
    last: Option<i64>,
    frames: u32,
    longest: i64,
    /// Sums over the window: style `advance` and canvas `snapshot` (µs),
    /// items, shadows and blurred layers drawn.
    advance_us: u64,
    snapshot_us: u64,
    items: u64,
    shadows: u64,
    blurs: u64,
    drawn: u64,
}

/// What one frame cost, for [`FrameStats`].
#[derive(Debug, Default, Clone, Copy)]
struct FrameCost {
    advance_us: u64,
    snapshot_us: u64,
    items: u64,
    shadows: u64,
    blurs: u64,
    /// 1 if the frame was drawn, 0 if skipped (nothing changed).
    drawn: u64,
}

impl FrameStats {
    const WINDOW_US: i64 = 5_000_000;

    fn frame(&mut self, time: i64, monitor: Option<&str>, cost: FrameCost) {
        if !log::log_enabled!(log::Level::Debug) {
            return;
        }
        self.advance_us += cost.advance_us;
        self.snapshot_us += cost.snapshot_us;
        self.items += cost.items;
        self.shadows += cost.shadows;
        self.blurs += cost.blurs;
        self.drawn += cost.drawn;
        if let Some(last) = self.last {
            self.longest = self.longest.max(time - last);
        }
        self.last = Some(time);
        self.frames += 1;
        let start = *self.window_start.get_or_insert(time);
        if time - start >= Self::WINDOW_US {
            let fps = f64::from(self.frames) * 1e6 / (time - start) as f64;
            let n = u64::from(self.frames.max(1));
            log::debug!(
                "{}: {fps:.1} fps, longest frame {:.1} ms; per frame: style {:.2} ms, \
                 snapshot {:.2} ms, {} items, {} shadows, {} blurred layers; {}% drawn",
                monitor.unwrap_or("?"),
                self.longest as f64 / 1000.0,
                self.advance_us as f64 / n as f64 / 1000.0,
                self.snapshot_us as f64 / n as f64 / 1000.0,
                self.items / n,
                self.shadows / n,
                self.blurs / n,
                self.drawn * 100 / n,
            );
            *self = Self {
                last: Some(time),
                ..Self::default()
            };
        }
    }
}

pub struct Player {
    canvas: SaverCanvas,
    monitor: gdk::Monitor,
    runner: StyleRunner,
    loader: Loader,
    playlist: Rc<RefCell<Playlist>>,
    viewport: Viewport,
    /// Paths taken from the playlist and prefetched, in order.
    upcoming: VecDeque<Arc<Path>>,
    in_flight: usize,
    arrived: Rc<RefCell<Vec<Arrival>>>,
    /// Frame time (µs) of the first frame.
    epoch: Option<i64>,
    fade: Fade,
    opacity: f32,
    stats: FrameStats,
    /// What the canvas drew last (background and layers), to skip redraws
    /// while nothing moves.
    drawn: Option<(gdk::RGBA, Vec<Layer>)>,
}

impl std::fmt::Debug for Player {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Player")
            .field("style", &self.runner.id())
            .field("viewport", &self.viewport)
            .field("in_flight", &self.in_flight)
            .finish()
    }
}

impl Player {
    pub fn new(
        canvas: SaverCanvas,
        monitor: gdk::Monitor,
        style: &str,
        speed: f64,
        phase: f64,
        loader: Loader,
        playlist: Rc<RefCell<Playlist>>,
    ) -> Self {
        let geometry = monitor.geometry();
        let viewport = Viewport::new(
            geometry.width() as f32,
            geometry.height() as f32,
            monitor.scale(),
        );
        let runner = StyleRunner::new(style, StyleContext::new(viewport, speed).with_phase(phase));
        log::info!(
            "monitor {} ({}×{} @{}): style {}",
            monitor.connector().as_deref().unwrap_or("?"),
            geometry.width(),
            geometry.height(),
            monitor.scale(),
            runner.id()
        );
        canvas.set_master_opacity(0.0);
        Self {
            canvas,
            monitor,
            runner,
            loader,
            playlist,
            viewport,
            upcoming: VecDeque::new(),
            in_flight: 0,
            arrived: Rc::default(),
            epoch: None,
            fade: Fade {
                from: 0.0,
                to: 1.0,
                start: None,
                duration: FADE_IN,
            },
            opacity: 0.0,
            stats: FrameStats::default(),
            drawn: None,
        }
    }

    pub fn monitor(&self) -> &gdk::Monitor {
        &self.monitor
    }

    /// Current global opacity (after the fade in, 1).
    pub fn opacity(&self) -> f32 {
        self.opacity
    }

    /// Starts fading the whole screen out over `duration` seconds.
    pub fn fade_out(&mut self, duration: f64) {
        self.fade = Fade {
            from: self.opacity,
            to: 0.0,
            start: None,
            duration,
        };
    }

    /// Runs one frame; `frame_time` is the frame clock time in µs.
    pub fn tick(&mut self, frame_time: i64) {
        let epoch = *self.epoch.get_or_insert(frame_time);
        let measure = log::log_enabled!(log::Level::Debug);
        let mut cost = FrameCost {
            snapshot_us: self.canvas.snapshot_us(),
            ..FrameCost::default()
        };
        let now = (frame_time - epoch) as f64 / 1e6;

        self.update_viewport();
        self.deliver(now);
        self.request(now);

        {
            let started = measure.then(std::time::Instant::now);
            let mut scene = self.canvas.scene_mut();
            self.runner.advance(now, &mut scene);
            if let Some(started) = started {
                cost.advance_us = started.elapsed().as_micros() as u64;
                for layer in &scene.layers {
                    cost.items += layer.items.len() as u64;
                    cost.shadows +=
                        layer.items.iter().filter(|i| i.shadow.is_some()).count() as u64;
                    cost.blurs += u64::from(layer.blur > 0.0);
                }
            }
        }
        let opacity = self.fade.value(now);
        let faded = opacity != self.opacity;
        self.opacity = opacity;
        self.canvas.set_master_opacity(self.opacity);
        let clock = self.canvas.update_clock();
        // Styles that pause (a print lying on the table, a slide holding)
        // rebuild the same scene: drawing it again would still cost GSK a
        // full frame, so only redraw when something changed.
        let scene_changed = {
            let scene = self.canvas.scene();
            let same = self
                .drawn
                .as_ref()
                .is_some_and(|(bg, layers)| scene.same_as(bg, layers));
            if !same {
                self.drawn = Some((scene.background, scene.layers.clone()));
            }
            !same
        };
        if scene_changed || faded || clock || self.canvas.warming_up() {
            cost.drawn = 1;
            self.canvas.queue_draw();
        }
        self.stats
            .frame(frame_time, self.monitor.connector().as_deref(), cost);
    }

    fn update_viewport(&mut self) {
        let (width, height) = (self.canvas.width(), self.canvas.height());
        if width <= 0 || height <= 0 {
            return;
        }
        // The monitor's (fractional) scale: the surface only learns it after
        // its first frames, and a wrong guess would decode the first photos
        // at the wrong size.
        let scale = self.monitor.scale();
        let viewport = Viewport::new(width as f32, height as f32, scale);
        if viewport != self.viewport {
            log::debug!("viewport {:?} → {viewport:?}", self.viewport);
            self.viewport = viewport;
            self.runner.resize(viewport);
        }
    }

    fn deliver(&mut self, now: f64) {
        let arrived: Vec<Arrival> = self.arrived.borrow_mut().drain(..).collect();
        for arrival in arrived {
            self.in_flight = self.in_flight.saturating_sub(1);
            match arrival {
                Ok(photo) => {
                    self.canvas.warm_up(&photo.texture);
                    self.runner.on_photo(photo, now);
                }
                Err(path) => {
                    self.playlist.borrow_mut().mark_bad(&path);
                    self.upcoming.retain(|p| *p != path);
                }
            }
        }
    }

    fn request(&mut self, now: f64) {
        let wanted = self
            .runner
            .photos_needed(now)
            .saturating_sub(self.in_flight)
            .min(MAX_REQUESTS_PER_FRAME);
        for _ in 0..wanted {
            let Some(path) = self.upcoming.pop_front().or_else(|| self.next_path()) else {
                break;
            };
            self.in_flight += 1;
            let arrived = Rc::clone(&self.arrived);
            let photo_path = Arc::clone(&path);
            self.loader.load(self.load_request(path), move |result| {
                let arrival = result
                    .map(|texture| Photo::new(texture, photo_path))
                    .map_err(|err| err.path);
                arrived.borrow_mut().push(arrival);
            });
        }
        // Keep the next few photos decoding in the background.
        while self.upcoming.len() < PREFETCH {
            let Some(path) = self.next_path() else { break };
            self.loader.prefetch(self.load_request(Arc::clone(&path)));
            self.upcoming.push_back(path);
        }
    }

    fn next_path(&self) -> Option<Arc<Path>> {
        self.playlist.borrow_mut().next_photo()
    }

    fn load_request(&self, path: Arc<Path>) -> LoadRequest {
        let spec = self.runner.photo_spec();
        LoadRequest::new(path, spec.target_size(&self.viewport), spec.fit)
    }

    /// Releases every texture this monitor holds.
    pub fn release(&mut self) {
        self.drawn = None;
        self.canvas.release();
        self.upcoming.clear();
        self.arrived.borrow_mut().clear();
    }
}
