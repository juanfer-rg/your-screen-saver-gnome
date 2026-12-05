//! The screensaver itself: one full-screen window per monitor showing the
//! photos with the configured style, until the user touches something.
//!
//! Entry point: [`run`], reused by `your-screen-saver preview` and by the idle
//! daemon (Stage 5).

pub mod canvas;
pub mod clock;
pub mod easing;
pub mod geometry;
pub mod player;
pub mod playlist;
pub mod scene;
pub mod window;

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, gio, glib};

use crate::loader::{Loader, CACHE_PER_MONITOR};
use crate::settings::{Settings, Speed};
use crate::source::PhotoSource;
use crate::styles;
use player::Player;
use playlist::Playlist;
use window::{InputHandler, MonitorWindow, WindowSetup};

/// Seconds of the fade out after the user touches something.
pub const FADE_OUT: f64 = 0.4;
/// How often the playlist takes new paths from the folder scanner.
const PUMP_INTERVAL: Duration = Duration::from_millis(100);
/// Delay between closing the windows and trimming the heap.
const TRIM_DELAY: Duration = Duration::from_secs(1);

/// What the screensaver shows, read once when it starts.
#[derive(Debug, Clone, PartialEq)]
pub struct SaverConfig {
    /// Style id (any spelling [`styles::normalize_id`] accepts).
    pub style: String,
    pub speed: Speed,
    pub source: PhotoSource,
    pub show_clock: bool,
    pub clock_24h: bool,
}

impl SaverConfig {
    /// The current settings.
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            style: settings.style(),
            speed: settings.speed(),
            source: settings.photo_source(),
            show_clock: settings.show_clock(),
            clock_24h: settings.clock_24h(),
        }
    }
}

/// Why the screensaver closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitReason {
    /// The user pressed a key, clicked, scrolled, moved the pointer or
    /// closed a window. The daemon locks the session here if configured.
    Dismissed,
    /// [`SaverHandle::stop`] was called (e.g. GNOME locked the screen).
    Stopped,
}

/// Called once when the screensaver has closed.
pub type ExitCallback = Box<dyn FnOnce(ExitReason)>;

/// Options for [`run`].
pub struct RunOptions {
    pub config: SaverConfig,
    /// Ask the compositor to send Super, Alt+Tab… to the screensaver (GNOME
    /// asks the user for permission the first time).
    pub inhibit_shortcuts: bool,
    /// Called once, after the windows are gone.
    pub on_exit: Option<ExitCallback>,
}

impl RunOptions {
    pub fn new(config: SaverConfig) -> Self {
        Self {
            config,
            inhibit_shortcuts: true,
            on_exit: None,
        }
    }

    pub fn on_exit(mut self, f: impl FnOnce(ExitReason) + 'static) -> Self {
        self.on_exit = Some(Box::new(f));
        self
    }

    pub fn inhibit_shortcuts(mut self, inhibit: bool) -> Self {
        self.inhibit_shortcuts = inhibit;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Running,
    FadingOut,
    Finished,
}

struct State {
    app: gtk::Application,
    config: SaverConfig,
    inhibit_shortcuts: bool,
    loader: Loader,
    playlist: Rc<RefCell<Playlist>>,
    windows: RefCell<Vec<MonitorWindow>>,
    phase: Cell<Phase>,
    on_exit: RefCell<Option<ExitCallback>>,
    hold: RefCell<Option<gio::ApplicationHoldGuard>>,
    monitors: RefCell<Option<(gio::ListModel, glib::SignalHandlerId)>>,
    pump: RefCell<Option<glib::SourceId>>,
    /// Keeps the state alive until it finishes (cleared in `finish`).
    keep_alive: RefCell<Option<Rc<State>>>,
}

/// Controls a running screensaver. Cheap to clone; dropping it does not
/// stop the screensaver.
#[derive(Clone)]
pub struct SaverHandle {
    state: Weak<State>,
}

impl std::fmt::Debug for SaverHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SaverHandle")
            .field("running", &self.is_running())
            .finish()
    }
}

impl SaverHandle {
    /// Whether the windows are still open (including the fade out).
    pub fn is_running(&self) -> bool {
        self.state
            .upgrade()
            .is_some_and(|state| state.phase.get() != Phase::Finished)
    }

    /// Fades out and closes, as if the user had touched something.
    pub fn dismiss(&self) {
        if let Some(state) = self.state.upgrade() {
            state.dismiss();
        }
    }

    /// Closes immediately (no fade) and frees every texture.
    pub fn stop(&self) {
        if let Some(state) = self.state.upgrade() {
            state.finish(ExitReason::Stopped);
        }
    }
}

/// Opens the screensaver on every monitor and returns at once; it runs on
/// the GTK main loop until dismissed or stopped, then calls
/// `options.on_exit`. Call it from the main thread once `app` is running
/// (e.g. in its `activate` handler). The windows belong to `app`, so their
/// Wayland `app_id` is the application id (`io.github.juanfer_rg.YourScreenSaver`),
/// which the helper extension uses to find them. The application is held
/// while the screensaver runs.
pub fn run(app: &impl IsA<gtk::Application>, options: RunOptions) -> SaverHandle {
    let app = app.as_ref().clone();
    let RunOptions {
        config,
        inhibit_shortcuts,
        on_exit,
    } = options;
    log::info!(
        "starting the screensaver: style {} (asked {:?}), speed {}, source {:?}",
        styles::resolve(&config.style),
        config.style,
        config.speed.nick(),
        config.source.config
    );
    let playlist = Playlist::with_scan(config.source.scan(), config.source.shuffle);
    let state = Rc::new(State {
        hold: RefCell::new(Some(app.hold())),
        app,
        config,
        inhibit_shortcuts,
        loader: Loader::new(CACHE_PER_MONITOR),
        playlist: Rc::new(RefCell::new(playlist)),
        windows: RefCell::default(),
        phase: Cell::new(Phase::Running),
        on_exit: RefCell::new(on_exit),
        monitors: RefCell::default(),
        pump: RefCell::default(),
        keep_alive: RefCell::default(),
    });
    state.keep_alive.replace(Some(Rc::clone(&state)));

    // Photos found by the scanner flow into the playlist.
    state.playlist.borrow_mut().pump();
    let weak = Rc::downgrade(&state);
    let pump = glib::timeout_add_local(PUMP_INTERVAL, move || {
        let Some(state) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        if state.playlist.borrow_mut().pump() {
            glib::ControlFlow::Continue
        } else {
            state.pump.take();
            glib::ControlFlow::Break
        }
    });
    state.pump.replace(Some(pump));

    match gdk::Display::default() {
        Some(display) => {
            let monitors = display.monitors();
            let weak = Rc::downgrade(&state);
            let id = monitors.connect_items_changed(move |_, _, _, _| {
                if let Some(state) = weak.upgrade() {
                    state.sync_monitors();
                }
            });
            state.monitors.replace(Some((monitors, id)));
            state.sync_monitors();
        }
        None => {
            log::error!("no display: cannot show the screensaver");
            state.finish(ExitReason::Stopped);
        }
    }
    SaverHandle {
        state: Rc::downgrade(&state),
    }
}

impl State {
    fn input_handler(self: &Rc<Self>) -> InputHandler {
        let weak = Rc::downgrade(self);
        Rc::new(move || {
            if let Some(state) = weak.upgrade() {
                state.dismiss();
            }
        })
    }

    /// Opens windows on new monitors and closes the ones whose monitor left.
    fn sync_monitors(self: &Rc<Self>) {
        if self.phase.get() != Phase::Running {
            return;
        }
        let monitors: Vec<gdk::Monitor> = self
            .monitors
            .borrow()
            .as_ref()
            .map(|(model, _)| {
                model
                    .iter::<gdk::Monitor>()
                    .filter_map(Result::ok)
                    .collect()
            })
            .unwrap_or_default();

        let mut windows = self.windows.borrow_mut();
        windows.retain(|w| {
            let keep = monitors.contains(&w.monitor) && w.monitor.is_valid();
            if !keep {
                log::info!("monitor {:?} removed", w.monitor.connector());
                w.destroy();
            }
            keep
        });
        for (index, monitor) in monitors.iter().enumerate() {
            if windows.iter().any(|w| w.monitor == *monitor) {
                continue;
            }
            let setup = WindowSetup {
                app: &self.app,
                monitor,
                show_clock: self.config.show_clock,
                clock_24h: self.config.clock_24h,
                inhibit_shortcuts: self.inhibit_shortcuts,
                on_input: self.input_handler(),
            };
            let window = MonitorWindow::new(setup, |canvas| {
                Player::new(
                    canvas,
                    monitor.clone(),
                    &self.config.style,
                    self.config.speed.factor(),
                    index as f64 / monitors.len() as f64,
                    self.loader.clone(),
                    Rc::clone(&self.playlist),
                )
            });
            windows.push(window);
        }
        self.loader
            .set_cache_capacity(CACHE_PER_MONITOR * windows.len().max(1));
    }

    fn dismiss(self: &Rc<Self>) {
        if self.phase.get() != Phase::Running {
            return;
        }
        log::info!("screensaver dismissed");
        self.phase.set(Phase::FadingOut);
        for window in self.windows.borrow().iter() {
            window.player.borrow_mut().fade_out(FADE_OUT);
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_secs_f64(FADE_OUT + 0.05), move || {
            if let Some(state) = weak.upgrade() {
                state.finish(ExitReason::Dismissed);
            }
        });
    }

    fn finish(&self, reason: ExitReason) {
        if self.phase.replace(Phase::Finished) == Phase::Finished {
            return;
        }
        if let Some(source) = self.pump.take() {
            source.remove();
        }
        if let Some((model, id)) = self.monitors.take() {
            model.disconnect(id);
        }
        for window in self.windows.take() {
            window.destroy();
        }
        self.loader.clear_cache();
        self.playlist.replace(Playlist::default());
        if let Some(on_exit) = self.on_exit.take() {
            on_exit(reason);
        }
        self.hold.take();
        log::info!("screensaver closed ({reason:?})");
        // GTK finalizes the destroyed windows (and their last textures) a
        // little later; then give the freed photo buffers back to the system.
        glib::timeout_add_local_once(TRIM_DELAY, || {
            crate::memory::trim();
            log::debug!("memory after closing: {}", crate::memory::describe());
        });
        self.keep_alive.take();
    }
}
