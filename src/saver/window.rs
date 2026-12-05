//! One full-screen window per monitor: black, no cursor, closes on input.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, glib};

use super::canvas::SaverCanvas;
use super::clock::Clock;
use super::player::Player;

/// Pointer movement (logical pixels) that dismisses the screensaver.
pub const MOTION_THRESHOLD: f64 = 10.0;
/// Input right after the windows open is ignored (the click on "Preview",
/// the Enter that started the command, the pointer settling…).
pub const INPUT_GRACE: Duration = Duration::from_millis(600);

/// CSS: the window itself is transparent so the canvas can fade in and out
/// over the desktop; once fully visible it is marked opaque (black), which
/// lets the compositor skip what is underneath.
const CSS: &str = "
window.yss-saver { background: none; box-shadow: none; }
window.yss-saver.yss-opaque { background-color: black; }
";

/// What a window reports to the screensaver.
pub type InputHandler = Rc<dyn Fn()>;

/// A window, its canvas and its engine.
pub struct MonitorWindow {
    pub monitor: gdk::Monitor,
    pub window: gtk::Window,
    pub canvas: SaverCanvas,
    pub player: Rc<RefCell<Player>>,
    tick: RefCell<Option<gtk::TickCallbackId>>,
}

impl std::fmt::Debug for MonitorWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MonitorWindow")
            .field("monitor", &self.monitor.connector())
            .finish()
    }
}

/// Everything a new window needs.
pub struct WindowSetup<'a> {
    pub app: &'a gtk::Application,
    pub monitor: &'a gdk::Monitor,
    pub show_clock: bool,
    pub clock_24h: bool,
    pub inhibit_shortcuts: bool,
    pub on_input: InputHandler,
}

fn install_css() {
    thread_local! {
        static INSTALLED: Cell<bool> = const { Cell::new(false) };
    }
    if INSTALLED.with(|done| done.replace(true)) {
        return;
    }
    let Some(display) = gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(CSS);
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

impl MonitorWindow {
    pub fn new(setup: WindowSetup<'_>, player: impl FnOnce(SaverCanvas) -> Player) -> Self {
        install_css();
        let monitor = setup.monitor.clone();
        let geometry = monitor.geometry();
        // Not `resizable(false)`: GTK would pin the size hints and Mutter
        // honours them even in fullscreen (the window stays at its default
        // size, e.g. the work area of a monitor with a dock).
        let window = gtk::Window::builder()
            .application(setup.app)
            .title("Your Screen Saver")
            .decorated(false)
            .default_width(geometry.width())
            .default_height(geometry.height())
            .build();
        // No theme background: the canvas paints black itself.
        window.remove_css_class("background");
        window.add_css_class("yss-saver");
        window.set_cursor_from_name(Some("none"));

        let canvas = SaverCanvas::new();
        canvas.set_cursor_from_name(Some("none"));
        if setup.show_clock {
            canvas.set_clock(Some(Clock::new(&canvas, setup.clock_24h)));
        }
        window.set_child(Some(&canvas));
        attach_input(&window, &setup.on_input);

        if setup.inhibit_shortcuts {
            window.connect_map(inhibit_shortcuts);
        }
        // Closing a window (Alt+F4…) counts as dismissing the screensaver.
        let on_input = Rc::clone(&setup.on_input);
        window.connect_close_request(move |_| {
            on_input();
            glib::Propagation::Stop
        });

        let player = Rc::new(RefCell::new(player(canvas.clone())));
        let this = Self {
            monitor: monitor.clone(),
            window: window.clone(),
            canvas: canvas.clone(),
            player: Rc::clone(&player),
            tick: RefCell::new(None),
        };
        let weak_window = window.downgrade();
        let id = canvas.add_tick_callback(move |_, clock| {
            let mut player = player.borrow_mut();
            player.tick(clock.frame_time());
            if let Some(window) = weak_window.upgrade() {
                let opaque = player.opacity() >= 1.0;
                if opaque != window.has_css_class("yss-opaque") {
                    if opaque {
                        window.add_css_class("yss-opaque");
                    } else {
                        window.remove_css_class("yss-opaque");
                    }
                }
            }
            glib::ControlFlow::Continue
        });
        this.tick.replace(Some(id));

        let connector = monitor.connector();
        window.connect_fullscreened_notify(move |window| {
            log::debug!(
                "window on {:?}: fullscreen = {}",
                connector,
                window.is_fullscreen()
            );
        });
        window.fullscreen_on_monitor(&monitor);
        window.present();
        canvas.grab_focus();
        this
    }

    /// Stops the animation, frees the textures and destroys the window.
    pub fn destroy(&self) {
        if let Some(id) = self.tick.take() {
            id.remove();
        }
        self.player.borrow_mut().release();
        self.window.destroy();
    }
}

fn inhibit_shortcuts(window: &gtk::Window) {
    let Some(toplevel) = window
        .surface()
        .and_then(|surface| surface.downcast::<gdk::Toplevel>().ok())
    else {
        log::warn!("cannot inhibit system shortcuts: no toplevel surface");
        return;
    };
    toplevel.inhibit_system_shortcuts(None::<&gdk::Event>);
    toplevel.connect_shortcuts_inhibited_notify(|toplevel| {
        log::info!(
            "system shortcuts inhibited: {}",
            toplevel.is_shortcuts_inhibited()
        );
    });
}

/// Keys, clicks, scrolling, touch and pointer motion beyond
/// [`MOTION_THRESHOLD`] call `on_input` (after [`INPUT_GRACE`]).
fn attach_input(window: &gtk::Window, on_input: &InputHandler) {
    let opened = Instant::now();
    let ready = move || opened.elapsed() >= INPUT_GRACE;

    let key = gtk::EventControllerKey::new();
    key.set_propagation_phase(gtk::PropagationPhase::Capture);
    let handler = Rc::clone(on_input);
    key.connect_key_pressed(move |_, _, _, _| {
        if ready() {
            handler();
        }
        glib::Propagation::Stop
    });
    window.add_controller(key);

    let click = gtk::GestureClick::new();
    click.set_button(0);
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    let handler = Rc::clone(on_input);
    click.connect_pressed(move |_, _, _, _| {
        if ready() {
            handler();
        }
    });
    window.add_controller(click);

    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
    scroll.set_propagation_phase(gtk::PropagationPhase::Capture);
    let handler = Rc::clone(on_input);
    scroll.connect_scroll(move |_, _, _| {
        if ready() {
            handler();
        }
        glib::Propagation::Stop
    });
    window.add_controller(scroll);

    // The first motion event (and everything during the grace period) only
    // sets the origin: windows appearing under the pointer generate motion.
    let motion = gtk::EventControllerMotion::new();
    motion.set_propagation_phase(gtk::PropagationPhase::Capture);
    let origin: Rc<Cell<Option<(f64, f64)>>> = Rc::default();
    let handler = Rc::clone(on_input);
    let moved = move |x: f64, y: f64| match origin.get() {
        Some((ox, oy)) if ready() => {
            if (x - ox).hypot(y - oy) > MOTION_THRESHOLD {
                handler();
            }
        }
        _ => origin.set(Some((x, y))),
    };
    let moved = Rc::new(moved);
    let on_motion = Rc::clone(&moved);
    motion.connect_motion(move |_, x, y| on_motion(x, y));
    motion.connect_enter(move |_, x, y| moved(x, y));
    window.add_controller(motion);
}
