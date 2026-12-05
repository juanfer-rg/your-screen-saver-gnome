//! The idle daemon (`your-screen-saver daemon`, run by the systemd user
//! service): waits for inactivity and opens the screensaver.
//!
//! Everything is event driven on the GTK main loop, there is no polling:
//! - `org.gnome.Mutter.IdleMonitor` fires an idle watch after `idle-minutes`
//!   (the watch is persistent: Mutter fires it again every time the user goes
//!   idle, so it is only registered again when `idle-minutes` changes or
//!   Mutter restarts).
//! - Before starting, `org.gnome.SessionManager.IsInhibited(8)` (something,
//!   e.g. a video, inhibits idle), `org.gnome.ScreenSaver.GetActive` (the
//!   session is locked or blanked) and "already running" are checked. When
//!   only the inhibitor stopped it, the start stays pending until the
//!   inhibitor goes away or the user comes back.
//! - `org.gnome.ScreenSaver.ActiveChanged(true)` (GNOME locks or blanks the
//!   screen) stops the screensaver and frees its textures.
//! - When the user dismisses the screensaver after `password-grace-seconds`
//!   and `require-password` is set, `org.gnome.ScreenSaver.Lock` is called.
//!
//! The decisions live in [`Daemon`], generic over the D-Bus side
//! ([`Session`]) and the windows ([`Saver`]) so they can be unit tested.
//! [`run`] wires it to zbus, GSettings and [`crate::saver`].

use std::cell::{Cell, RefCell};
use std::pin::pin;
use std::process::ExitCode;
use std::rc::Rc;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use futures_channel::mpsc;
use futures_util::{Stream, StreamExt};
use gtk::prelude::*;
use gtk::{gio, glib};

use crate::saver::{self, ExitReason, SaverConfig, SaverHandle};
use crate::settings::{keys, Settings};
use crate::shell_ext;
use crate::APP_ID;

/// Well-known D-Bus name owned by the running daemon (one per session).
pub const BUS_NAME: &str = "io.github.juanfer_rg.YourScreenSaver.Daemon";

/// `org.gnome.SessionManager` inhibit flag for "idle" (session is idle).
const INHIBIT_IDLE: u32 = 8;

/// Exit status when this is not a GNOME session (no Mutter IdleMonitor).
/// The systemd unit does not restart on it (`RestartPreventExitStatus=2`).
pub const EXIT_UNSUPPORTED: u8 = 2;

/// [`serve`] failed because the desktop is not GNOME Shell.
#[derive(Debug)]
struct Unsupported(String);

impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "org.gnome.Mutter.IdleMonitor is not available ({}). YourScreenSaver \
             needs GNOME Shell (GNOME 46 or newer); the daemon cannot run on this desktop",
            self.0
        )
    }
}

impl std::error::Error for Unsupported {}

/// What the daemon reads from GSettings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DaemonConfig {
    /// 0 = never start.
    pub idle_minutes: u32,
    pub require_password: bool,
    /// Dismissing the screensaver earlier than this does not lock.
    pub grace: Duration,
}

impl DaemonConfig {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            idle_minutes: settings.idle_minutes(),
            require_password: settings.require_password(),
            grace: Duration::from_secs(settings.password_grace_seconds().into()),
        }
    }

    /// Interval of the idle watch in milliseconds, `None` when disabled.
    pub fn idle_interval_ms(&self) -> Option<u64> {
        (self.idle_minutes > 0).then(|| u64::from(self.idle_minutes) * 60_000)
    }

    /// Whether dismissing the screensaver after `ran_for` locks the session.
    pub fn locks_after(&self, ran_for: Duration) -> bool {
        self.require_password && ran_for >= self.grace
    }
}

/// Something that happened, fed to [`Daemon::handle`] one at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// The idle settings changed (sent for any of the watched keys).
    Config(DaemonConfig),
    /// `IdleMonitor.WatchFired(id)`.
    WatchFired(u32),
    /// `ScreenSaver.ActiveChanged`: GNOME's lock/blank shield went up or down.
    ShieldActive(bool),
    /// `SessionManager.InhibitorRemoved`.
    InhibitorRemoved,
    /// The IdleMonitor service got a new owner (gnome-shell restarted on
    /// X11): every watch is gone.
    IdleMonitorRestarted,
    /// The screensaver closed after running for `ran_for`.
    SaverExited {
        reason: ExitReason,
        ran_for: Duration,
    },
}

/// The GNOME session services the daemon talks to.
#[allow(async_fn_in_trait)] // only used with concrete types, never `dyn`/`Send`
pub trait Session {
    /// `IdleMonitor.AddIdleWatch(interval_ms)`.
    async fn add_idle_watch(&self, interval_ms: u64) -> Result<u32>;
    /// `IdleMonitor.AddUserActiveWatch()` (fires once).
    async fn add_user_active_watch(&self) -> Result<u32>;
    /// `IdleMonitor.RemoveWatch(id)`.
    async fn remove_watch(&self, id: u32) -> Result<()>;
    /// `SessionManager.IsInhibited(8)`.
    async fn idle_inhibited(&self) -> Result<bool>;
    /// `ScreenSaver.GetActive()`: locked or blanked.
    async fn shield_active(&self) -> Result<bool>;
    /// `ScreenSaver.Lock()`.
    async fn lock(&self) -> Result<()>;
}

/// The screensaver windows.
pub trait Saver {
    /// Opens the screensaver; [`Event::SaverExited`] must follow when it
    /// closes.
    fn start(&self);
    /// Closes it at once and frees the textures.
    fn stop(&self);
    fn is_running(&self) -> bool;
}

/// What [`Daemon::try_start`] decided (for logs and tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartOutcome {
    Started,
    AlreadyRunning,
    ShieldActive,
    /// Waits for the inhibitor to go away (or the user to come back).
    Inhibited,
}

/// The daemon's state machine.
pub struct Daemon<S, V> {
    session: S,
    saver: V,
    config: DaemonConfig,
    idle_watch: Option<u32>,
    /// Registered while a start is pending on an inhibitor.
    active_watch: Option<u32>,
    pending: bool,
}

impl<S: Session, V: Saver> Daemon<S, V> {
    pub fn new(session: S, saver: V, config: DaemonConfig) -> Self {
        Self {
            session,
            saver,
            config,
            idle_watch: None,
            active_watch: None,
            pending: false,
        }
    }

    pub fn config(&self) -> DaemonConfig {
        self.config
    }

    /// Id of the idle watch, `None` when `idle-minutes` is 0.
    pub fn idle_watch(&self) -> Option<u32> {
        self.idle_watch
    }

    /// Whether a start is waiting for an inhibitor to go away.
    pub fn is_pending(&self) -> bool {
        self.pending
    }

    pub fn session(&self) -> &S {
        &self.session
    }

    pub fn saver(&self) -> &V {
        &self.saver
    }

    /// Registers the idle watch. Fails if the IdleMonitor is unreachable.
    pub async fn init(&mut self) -> Result<()> {
        self.arm().await
    }

    pub async fn handle(&mut self, event: Event) {
        log::debug!("event: {event:?}");
        match event {
            Event::Config(config) => {
                let old = std::mem::replace(&mut self.config, config);
                if old.idle_minutes != config.idle_minutes {
                    log::info!("idle-minutes changed to {}", config.idle_minutes);
                    if let Err(err) = self.arm().await {
                        log::error!("{err:#}");
                    }
                }
            }
            Event::WatchFired(id) if Some(id) == self.idle_watch => {
                log::info!("idle for {} min", self.config.idle_minutes);
                let outcome = self.try_start().await;
                log::info!("start: {outcome:?}");
            }
            Event::WatchFired(id) if Some(id) == self.active_watch => {
                self.active_watch = None;
                if self.pending {
                    log::info!("user active again: start cancelled");
                }
                self.pending = false;
            }
            Event::WatchFired(_) => {}
            Event::InhibitorRemoved => {
                if self.pending && self.idle_watch.is_some() {
                    let outcome = self.try_start().await;
                    log::info!("inhibitor removed while idle, start: {outcome:?}");
                }
            }
            Event::ShieldActive(true) => {
                self.cancel_pending().await;
                if self.saver.is_running() {
                    log::info!("GNOME locked or blanked the screen: stopping the screensaver");
                    self.saver.stop();
                }
            }
            Event::ShieldActive(false) => {}
            Event::IdleMonitorRestarted => {
                log::info!("the IdleMonitor restarted: registering the watches again");
                self.idle_watch = None;
                self.active_watch = None;
                self.pending = false;
                if let Err(err) = self.arm().await {
                    log::error!("{err:#}");
                }
            }
            Event::SaverExited { reason, ran_for } => {
                log::info!("screensaver exited ({reason:?}) after {ran_for:.1?}");
                if reason == ExitReason::Dismissed && self.config.locks_after(ran_for) {
                    log::info!("locking the session");
                    if let Err(err) = self.session.lock().await {
                        log::error!("cannot lock the session: {err:#}");
                    }
                }
                // The idle watch is persistent: Mutter fires it again after
                // the next `idle-minutes` of inactivity.
            }
        }
    }

    /// Opens the screensaver unless something prevents it.
    pub async fn try_start(&mut self) -> StartOutcome {
        if self.saver.is_running() {
            return StartOutcome::AlreadyRunning;
        }
        if self.session.shield_active().await.unwrap_or_else(|err| {
            log::warn!("cannot ask whether the screen is locked: {err:#}");
            false
        }) {
            self.cancel_pending().await;
            return StartOutcome::ShieldActive;
        }
        if self.session.idle_inhibited().await.unwrap_or_else(|err| {
            log::warn!("cannot ask for idle inhibitors: {err:#}");
            false
        }) {
            self.pending = true;
            if self.active_watch.is_none() {
                match self.session.add_user_active_watch().await {
                    Ok(id) => self.active_watch = Some(id),
                    Err(err) => log::warn!("cannot watch for user activity: {err:#}"),
                }
            }
            return StartOutcome::Inhibited;
        }
        self.cancel_pending().await;
        self.saver.start();
        StartOutcome::Started
    }

    async fn cancel_pending(&mut self) {
        self.pending = false;
        if let Some(id) = self.active_watch.take() {
            self.remove(id).await;
        }
    }

    /// (Re)registers the idle watch for the current `idle-minutes`.
    async fn arm(&mut self) -> Result<()> {
        self.cancel_pending().await;
        if let Some(id) = self.idle_watch.take() {
            self.remove(id).await;
        }
        if let Some(ms) = self.config.idle_interval_ms() {
            let id = self.session.add_idle_watch(ms).await?;
            log::info!("idle watch {id}: {} min", self.config.idle_minutes);
            self.idle_watch = Some(id);
        } else {
            log::info!("idle-minutes is 0: the screensaver never starts on its own");
        }
        Ok(())
    }

    async fn remove(&self, id: u32) {
        if let Err(err) = self.session.remove_watch(id).await {
            log::warn!("cannot remove idle watch {id}: {err:#}");
        }
    }
}

// --- D-Bus -----------------------------------------------------------------

#[zbus::proxy(
    interface = "org.gnome.Mutter.IdleMonitor",
    default_service = "org.gnome.Mutter.IdleMonitor",
    default_path = "/org/gnome/Mutter/IdleMonitor/Core"
)]
trait IdleMonitor {
    fn get_idletime(&self) -> zbus::Result<u64>;
    fn add_idle_watch(&self, interval: u64) -> zbus::Result<u32>;
    fn add_user_active_watch(&self) -> zbus::Result<u32>;
    fn remove_watch(&self, id: u32) -> zbus::Result<()>;
    #[zbus(signal)]
    fn watch_fired(&self, id: u32) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.gnome.SessionManager",
    default_service = "org.gnome.SessionManager",
    default_path = "/org/gnome/SessionManager"
)]
trait SessionManager {
    fn is_inhibited(&self, flags: u32) -> zbus::Result<bool>;
    #[zbus(signal)]
    fn inhibitor_removed(&self, id: zbus::ObjectPath<'_>) -> zbus::Result<()>;
}

#[zbus::proxy(
    interface = "org.gnome.ScreenSaver",
    default_service = "org.gnome.ScreenSaver",
    default_path = "/org/gnome/ScreenSaver"
)]
trait ScreenSaver {
    fn get_active(&self) -> zbus::Result<bool>;
    fn lock(&self) -> zbus::Result<()>;
    #[zbus(signal)]
    fn active_changed(&self, new_value: bool) -> zbus::Result<()>;
}

/// [`Session`] over the real D-Bus services.
struct DbusSession {
    idle: IdleMonitorProxy<'static>,
    session: SessionManagerProxy<'static>,
    screensaver: ScreenSaverProxy<'static>,
}

impl Session for DbusSession {
    async fn add_idle_watch(&self, interval_ms: u64) -> Result<u32> {
        Ok(self.idle.add_idle_watch(interval_ms).await?)
    }

    async fn add_user_active_watch(&self) -> Result<u32> {
        Ok(self.idle.add_user_active_watch().await?)
    }

    async fn remove_watch(&self, id: u32) -> Result<()> {
        Ok(self.idle.remove_watch(id).await?)
    }

    async fn idle_inhibited(&self) -> Result<bool> {
        Ok(self.session.is_inhibited(INHIBIT_IDLE).await?)
    }

    async fn shield_active(&self) -> Result<bool> {
        Ok(self.screensaver.get_active().await?)
    }

    async fn lock(&self) -> Result<()> {
        Ok(self.screensaver.lock().await?)
    }
}

/// [`Saver`] over [`crate::saver::run`].
struct GtkSaver {
    app: gtk::Application,
    settings: Settings,
    events: mpsc::UnboundedSender<Event>,
    handle: RefCell<Option<SaverHandle>>,
}

impl Saver for GtkSaver {
    fn start(&self) {
        let started = Instant::now();
        let events = self.events.clone();
        let options = saver::RunOptions::new(SaverConfig::from_settings(&self.settings))
            .inhibit_shortcuts(true)
            .on_exit(move |reason| {
                let _ = events.unbounded_send(Event::SaverExited {
                    reason,
                    ran_for: started.elapsed(),
                });
            });
        let handle = saver::run(&self.app, options);
        self.handle.replace(Some(handle));
    }

    fn stop(&self) {
        if let Some(handle) = self.handle.take() {
            handle.stop();
        }
    }

    fn is_running(&self) -> bool {
        self.handle
            .borrow()
            .as_ref()
            .is_some_and(SaverHandle::is_running)
    }
}

/// Runs the daemon until the process is killed. Returns success at once if
/// another daemon already runs in this session, and [`EXIT_UNSUPPORTED`] if
/// this is not a GNOME session (no Mutter IdleMonitor).
pub fn run(settings: Settings) -> ExitCode {
    // NON_UNIQUE: the windows keep the app id `APP_ID` (the helper
    // extension looks for it) without clashing with the preferences;
    // uniqueness comes from the `BUS_NAME` D-Bus name instead.
    let app = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let failed = Rc::new(Cell::new(None::<ExitCode>));
    let settings = RefCell::new(Some(settings));
    let status = Rc::clone(&failed);
    app.connect_activate(move |app| {
        let Some(settings) = settings.take() else {
            return;
        };
        let hold = app.hold();
        let app = app.clone();
        let failed = Rc::clone(&status);
        glib::spawn_future_local(async move {
            if let Err(err) = serve(&app, settings).await {
                log::error!("{err:#}");
                failed.set(Some(if err.is::<Unsupported>() {
                    ExitCode::from(EXIT_UNSUPPORTED)
                } else {
                    ExitCode::FAILURE
                }));
            }
            drop(hold);
            app.quit();
        });
    });
    let code = app.run_with_args::<&str>(&[]);
    failed.take().unwrap_or_else(|| code.into())
}

/// Sets everything up and handles events forever. Returns `Ok` only if
/// another daemon already owns [`BUS_NAME`].
async fn serve(app: &gtk::Application, settings: Settings) -> Result<()> {
    let conn = zbus::Connection::session()
        .await
        .context("cannot connect to the D-Bus session bus")?;

    let flags = zbus::fdo::RequestNameFlags::DO_NOT_QUEUE;
    match conn.request_name_with_flags(BUS_NAME, flags).await {
        Ok(zbus::fdo::RequestNameReply::PrimaryOwner)
        | Ok(zbus::fdo::RequestNameReply::AlreadyOwner) => {}
        Ok(_) | Err(zbus::Error::NameTaken) => {
            log::info!("another daemon is already running ({BUS_NAME}); exiting");
            return Ok(());
        }
        Err(err) => return Err(err).context(format!("cannot own {BUS_NAME}")),
    }

    let idle = IdleMonitorProxy::new(&conn).await?;
    idle.get_idletime()
        .await
        .map_err(|err| Unsupported(err.to_string()))?;
    let session = SessionManagerProxy::new(&conn).await?;
    let screensaver = ScreenSaverProxy::new(&conn).await?;

    check_helper_extension(&conn).await;

    // Subscribe to every signal before registering the watch.
    let (tx, mut rx) = mpsc::unbounded();
    forward(idle.receive_watch_fired().await?, &tx, |signal| {
        signal.args().ok().map(|args| Event::WatchFired(args.id))
    });
    forward(idle.inner().receive_owner_changed().await?, &tx, |owner| {
        owner.map(|_| Event::IdleMonitorRestarted)
    });
    forward(screensaver.receive_active_changed().await?, &tx, |signal| {
        signal
            .args()
            .ok()
            .map(|args| Event::ShieldActive(args.new_value))
    });
    forward(session.receive_inhibitor_removed().await?, &tx, |_| {
        Some(Event::InhibitorRemoved)
    });
    {
        let tx = tx.clone();
        let watched = settings.clone();
        settings.gio().connect_changed(None, move |_, key| {
            if matches!(
                key,
                keys::IDLE_MINUTES | keys::REQUIRE_PASSWORD | keys::PASSWORD_GRACE_SECONDS
            ) {
                let _ = tx.unbounded_send(Event::Config(DaemonConfig::from_settings(&watched)));
            }
        });
    }

    let config = DaemonConfig::from_settings(&settings);
    let saver = GtkSaver {
        app: app.clone(),
        settings,
        events: tx,
        handle: RefCell::default(),
    };
    let mut daemon = Daemon::new(
        DbusSession {
            idle,
            session,
            screensaver,
        },
        saver,
        config,
    );
    daemon
        .init()
        .await
        .context("cannot register the idle watch")?;
    log::info!("daemon ready ({BUS_NAME})");

    while let Some(event) = rx.next().await {
        daemon.handle(event).await;
    }
    Err(anyhow!("the event channel closed"))
}

/// Feeds the items of `stream` mapped by `map` into the event channel.
fn forward<S, F>(stream: S, tx: &mpsc::UnboundedSender<Event>, map: F)
where
    S: Stream + 'static,
    F: Fn(S::Item) -> Option<Event> + 'static,
{
    let tx = tx.clone();
    glib::spawn_future_local(async move {
        let mut stream = pin!(stream);
        while let Some(item) = stream.next().await {
            if let Some(event) = map(item) {
                if tx.unbounded_send(event).is_err() {
                    break;
                }
            }
        }
    });
}

/// Logs a warning when the helper extension is not active (the screensaver
/// would open below the focused window).
async fn check_helper_extension(conn: &zbus::Connection) {
    let status = match shell_ext::ShellExtensions::new(conn).await {
        Ok(shell) => shell.helper_status().await,
        Err(err) => Err(err),
    };
    match status {
        Ok(status) if status.is_active() => {
            log::info!("helper extension {} is active", shell_ext::HELPER_UUID)
        }
        Ok(status) => log::warn!(
            "helper extension {} is not active ({}): the screensaver may open \
             below the focused window",
            shell_ext::HELPER_UUID,
            status.describe()
        ),
        Err(err) => log::warn!("cannot check the helper extension: {err:#}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use std::task::{Context, Poll, Waker};

    /// The mocks never wait, so one poll finishes any future.
    fn block_on<F: Future>(future: F) -> F::Output {
        let mut future = pin!(future);
        match future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
        {
            Poll::Ready(output) => output,
            Poll::Pending => panic!("mock future pending"),
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Call {
        AddIdle(u64),
        AddActive,
        Remove(u32),
        Lock,
        Start,
        Stop,
    }

    #[derive(Default)]
    struct World {
        calls: RefCell<Vec<Call>>,
        next_id: Cell<u32>,
        inhibited: Cell<bool>,
        shield: Cell<bool>,
        running: Cell<bool>,
        fail_add: Cell<bool>,
    }

    impl World {
        fn take(&self) -> Vec<Call> {
            self.calls.take()
        }

        fn id(&self) -> u32 {
            self.next_id.set(self.next_id.get() + 1);
            self.next_id.get()
        }
    }

    #[derive(Clone, Default)]
    struct Mock(Rc<World>);

    impl Session for Mock {
        async fn add_idle_watch(&self, interval_ms: u64) -> Result<u32> {
            if self.0.fail_add.get() {
                anyhow::bail!("no IdleMonitor");
            }
            self.0.calls.borrow_mut().push(Call::AddIdle(interval_ms));
            Ok(self.0.id())
        }
        async fn add_user_active_watch(&self) -> Result<u32> {
            self.0.calls.borrow_mut().push(Call::AddActive);
            Ok(self.0.id())
        }
        async fn remove_watch(&self, id: u32) -> Result<()> {
            self.0.calls.borrow_mut().push(Call::Remove(id));
            Ok(())
        }
        async fn idle_inhibited(&self) -> Result<bool> {
            Ok(self.0.inhibited.get())
        }
        async fn shield_active(&self) -> Result<bool> {
            Ok(self.0.shield.get())
        }
        async fn lock(&self) -> Result<()> {
            self.0.calls.borrow_mut().push(Call::Lock);
            self.0.shield.set(true);
            Ok(())
        }
    }

    impl Saver for Mock {
        fn start(&self) {
            self.0.calls.borrow_mut().push(Call::Start);
            self.0.running.set(true);
        }
        fn stop(&self) {
            self.0.calls.borrow_mut().push(Call::Stop);
        }
        fn is_running(&self) -> bool {
            self.0.running.get()
        }
    }

    fn config(idle_minutes: u32, require_password: bool, grace_secs: u64) -> DaemonConfig {
        DaemonConfig {
            idle_minutes,
            require_password,
            grace: Duration::from_secs(grace_secs),
        }
    }

    fn daemon(config: DaemonConfig) -> (Daemon<Mock, Mock>, Rc<World>) {
        let mock = Mock::default();
        let world = Rc::clone(&mock.0);
        let mut daemon = Daemon::new(mock.clone(), mock, config);
        block_on(daemon.init()).unwrap();
        (daemon, world)
    }

    /// The saver closed: what `saver::run` reports through `on_exit`.
    fn exited(d: &mut Daemon<Mock, Mock>, w: &World, reason: ExitReason, secs: u64) {
        w.running.set(false);
        block_on(d.handle(Event::SaverExited {
            reason,
            ran_for: Duration::from_secs(secs),
        }));
    }

    #[test]
    fn arms_the_idle_watch_with_minutes_in_ms() {
        let (d, w) = daemon(config(5, false, 0));
        assert_eq!(w.take(), [Call::AddIdle(300_000)]);
        assert_eq!(d.idle_watch(), Some(1));
    }

    #[test]
    fn zero_minutes_never_arms() {
        let (mut d, w) = daemon(config(0, false, 0));
        assert_eq!(w.take(), []);
        assert_eq!(d.idle_watch(), None);
        // A stray watch id (e.g. from an older registration) does nothing.
        block_on(d.handle(Event::WatchFired(1)));
        assert_eq!(w.take(), []);
    }

    #[test]
    fn idle_starts_the_saver() {
        let (mut d, w) = daemon(config(1, false, 0));
        w.take();
        block_on(d.handle(Event::WatchFired(1)));
        assert_eq!(w.take(), [Call::Start]);
        // Another fire while it runs does not open a second one.
        block_on(d.handle(Event::WatchFired(1)));
        assert_eq!(w.take(), []);
    }

    #[test]
    fn unrelated_watch_ids_are_ignored() {
        let (mut d, w) = daemon(config(1, false, 0));
        w.take();
        block_on(d.handle(Event::WatchFired(42)));
        assert_eq!(w.take(), []);
    }

    #[test]
    fn locked_session_does_not_start() {
        let (mut d, w) = daemon(config(1, false, 0));
        w.take();
        w.shield.set(true);
        assert_eq!(block_on(d.try_start()), StartOutcome::ShieldActive);
        assert_eq!(w.take(), []);
        assert!(!d.is_pending());
    }

    #[test]
    fn inhibited_waits_for_the_inhibitor_to_go_away() {
        let (mut d, w) = daemon(config(1, false, 0));
        w.take();
        w.inhibited.set(true);
        block_on(d.handle(Event::WatchFired(1)));
        assert_eq!(w.take(), [Call::AddActive]);
        assert!(d.is_pending());
        // Another inhibitor going away while the video still plays.
        block_on(d.handle(Event::InhibitorRemoved));
        assert_eq!(w.take(), []);
        // The video ends while the user is still away: start now.
        w.inhibited.set(false);
        block_on(d.handle(Event::InhibitorRemoved));
        assert_eq!(w.take(), [Call::Remove(2), Call::Start]);
        assert!(!d.is_pending());
    }

    #[test]
    fn user_activity_cancels_the_pending_start() {
        let (mut d, w) = daemon(config(1, false, 0));
        w.take();
        w.inhibited.set(true);
        block_on(d.handle(Event::WatchFired(1)));
        assert_eq!(w.take(), [Call::AddActive]);
        // The active watch (id 2) fires once and Mutter drops it.
        block_on(d.handle(Event::WatchFired(2)));
        assert!(!d.is_pending());
        w.inhibited.set(false);
        block_on(d.handle(Event::InhibitorRemoved));
        assert_eq!(w.take(), []);
    }

    #[test]
    fn dismissed_after_the_grace_period_locks() {
        let (mut d, w) = daemon(config(1, true, 5));
        w.take();
        block_on(d.handle(Event::WatchFired(1)));
        exited(&mut d, &w, ExitReason::Dismissed, 6);
        assert_eq!(w.take(), [Call::Start, Call::Lock]);
    }

    #[test]
    fn dismissed_within_the_grace_period_does_not_lock() {
        let (mut d, w) = daemon(config(1, true, 5));
        w.take();
        block_on(d.handle(Event::WatchFired(1)));
        exited(&mut d, &w, ExitReason::Dismissed, 4);
        assert_eq!(w.take(), [Call::Start]);
    }

    #[test]
    fn zero_grace_always_locks_and_no_password_never_does() {
        assert!(config(1, true, 0).locks_after(Duration::ZERO));
        assert!(!config(1, false, 0).locks_after(Duration::from_secs(3600)));
        assert!(config(1, true, 5).locks_after(Duration::from_secs(5)));
    }

    #[test]
    fn gnome_locking_stops_without_locking_again() {
        let (mut d, w) = daemon(config(1, true, 0));
        w.take();
        block_on(d.handle(Event::WatchFired(1)));
        block_on(d.handle(Event::ShieldActive(true)));
        exited(&mut d, &w, ExitReason::Stopped, 120);
        assert_eq!(w.take(), [Call::Start, Call::Stop]);
    }

    #[test]
    fn shield_without_saver_does_nothing() {
        let (mut d, w) = daemon(config(1, false, 0));
        w.take();
        block_on(d.handle(Event::ShieldActive(true)));
        block_on(d.handle(Event::ShieldActive(false)));
        assert_eq!(w.take(), []);
    }

    #[test]
    fn rearmed_after_exit_starts_again() {
        let (mut d, w) = daemon(config(1, false, 0));
        w.take();
        block_on(d.handle(Event::WatchFired(1)));
        exited(&mut d, &w, ExitReason::Dismissed, 30);
        // Same persistent watch, next idle period.
        block_on(d.handle(Event::WatchFired(1)));
        assert_eq!(w.take(), [Call::Start, Call::Start]);
    }

    #[test]
    fn changing_idle_minutes_rearms() {
        let (mut d, w) = daemon(config(5, false, 0));
        w.take();
        block_on(d.handle(Event::Config(config(10, false, 0))));
        assert_eq!(w.take(), [Call::Remove(1), Call::AddIdle(600_000)]);
        assert_eq!(d.idle_watch(), Some(2));
        // The old id no longer starts anything.
        block_on(d.handle(Event::WatchFired(1)));
        assert_eq!(w.take(), []);
        // Other keys do not touch the watch.
        block_on(d.handle(Event::Config(config(10, true, 30))));
        assert_eq!(w.take(), []);
        assert!(d.config().require_password);
    }

    #[test]
    fn idle_minutes_zero_disarms_and_back_rearms() {
        let (mut d, w) = daemon(config(5, false, 0));
        w.take();
        block_on(d.handle(Event::Config(config(0, false, 0))));
        assert_eq!(w.take(), [Call::Remove(1)]);
        assert_eq!(d.idle_watch(), None);
        block_on(d.handle(Event::WatchFired(1)));
        assert_eq!(w.take(), []);
        block_on(d.handle(Event::Config(config(1, false, 0))));
        assert_eq!(w.take(), [Call::AddIdle(60_000)]);
    }

    #[test]
    fn disarming_drops_a_pending_start() {
        let (mut d, w) = daemon(config(1, false, 0));
        w.take();
        w.inhibited.set(true);
        block_on(d.handle(Event::WatchFired(1)));
        block_on(d.handle(Event::Config(config(0, false, 0))));
        assert_eq!(
            w.take(),
            [Call::AddActive, Call::Remove(2), Call::Remove(1)]
        );
        w.inhibited.set(false);
        block_on(d.handle(Event::InhibitorRemoved));
        assert_eq!(w.take(), []);
    }

    #[test]
    fn idle_monitor_restart_registers_again() {
        let (mut d, w) = daemon(config(2, false, 0));
        w.take();
        block_on(d.handle(Event::IdleMonitorRestarted));
        // The old watches died with the old owner: nothing to remove.
        assert_eq!(w.take(), [Call::AddIdle(120_000)]);
        assert_eq!(d.idle_watch(), Some(2));
    }

    #[test]
    fn init_fails_without_idle_monitor() {
        let mock = Mock::default();
        mock.0.fail_add.set(true);
        let mut d = Daemon::new(mock.clone(), mock, config(1, false, 0));
        assert!(block_on(d.init()).is_err());
    }
}
