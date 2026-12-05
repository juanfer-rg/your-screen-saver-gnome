use std::process::ExitCode;

use clap::{Parser, Subcommand};

use gtk::prelude::*;
use gtk::{gio, glib};
use yourscreensaver::settings::Settings;
use yourscreensaver::shell_ext::{self, ShellExtensions};
use yourscreensaver::{daemon, i18n, memory, prefs, saver, APP_ID};

/// macOS-style photo screensaver for GNOME.
#[derive(Debug, Parser)]
#[command(name = "your-screen-saver", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Watch for inactivity and start the screensaver (run by the systemd user service).
    Daemon,
    /// Show the screensaver now, until a key or the mouse is used.
    Preview {
        /// Style to preview instead of the configured one (e.g. "classic").
        #[arg(long, value_name = "ID")]
        style: Option<String>,
        /// Development: open and close the screensaver this many times,
        /// logging the memory use after each close (no input needed).
        #[arg(long, value_name = "N", hide = true)]
        cycles: Option<u32>,
        /// Development: seconds each cycle runs before it is dismissed.
        #[arg(long, value_name = "SECONDS", default_value_t = 20, hide = true)]
        seconds: u64,
    },
    /// Open the preferences window (default).
    Prefs,
    /// Show the state of the helper GNOME Shell extension (keeps the screensaver on top).
    Helper {
        /// Enable it through org.gnome.Shell.Extensions.
        #[arg(long)]
        enable: bool,
    },
}

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    i18n::init();
    memory::tune_allocator();

    let cli = Cli::parse();
    if let Some(Command::Helper { enable }) = cli.command {
        return helper(enable);
    }
    let settings = match Settings::new() {
        Ok(settings) => settings,
        Err(err) => {
            log::error!("{err:#}");
            return ExitCode::FAILURE;
        }
    };

    match cli.command.unwrap_or(Command::Prefs) {
        Command::Daemon => daemon::run(settings),
        Command::Preview {
            style,
            cycles,
            seconds,
        } => preview(&settings, style, cycles, seconds),
        Command::Helper { .. } => unreachable!("handled above"),
        Command::Prefs => prefs::run(settings),
    }
}

/// `your-screen-saver helper [--enable]`: prints the helper extension's
/// state (and enables it). Exits with failure if it is not active.
fn helper(enable: bool) -> ExitCode {
    let result = zbus::block_on(async {
        let shell = ShellExtensions::session().await?;
        if enable {
            shell.enable_helper().await
        } else {
            shell.helper_status().await
        }
    });
    match result {
        Ok(status) => {
            println!("{}: {}", shell_ext::HELPER_UUID, status.describe());
            if status.is_active() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(err) => {
            log::error!("{err:#}");
            ExitCode::FAILURE
        }
    }
}

/// `your-screen-saver preview [--style ID]`: shows the screensaver with the
/// current settings (or the given style) and exits when it is dismissed.
/// With `--cycles N` it instead opens and dismisses it `N` times by itself
/// (each run lasting `seconds`), logging the process memory after every
/// close: the same start/close cycle the daemon goes through.
fn preview(
    settings: &Settings,
    style: Option<String>,
    cycles: Option<u32>,
    seconds: u64,
) -> ExitCode {
    let mut config = saver::SaverConfig::from_settings(settings);
    if let Some(style) = style {
        config.style = style;
    }
    // NON_UNIQUE: a running preferences window (same app id) must not
    // swallow the preview through D-Bus activation.
    let app = gtk::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let config = std::cell::RefCell::new(Some(config));
    app.connect_activate(move |app| {
        let Some(config) = config.take() else { return };
        match cycles {
            Some(cycles) => {
                log::info!("idle baseline: {}", memory::describe());
                // The cycles hold the application themselves between runs.
                let hold = app.hold();
                run_cycles(app, config, cycles.max(1), seconds, 1, hold);
            }
            None => {
                let quit = app.downgrade();
                saver::run(
                    app,
                    saver::RunOptions::new(config).on_exit(move |_| {
                        if let Some(app) = quit.upgrade() {
                            app.quit();
                        }
                    }),
                );
            }
        }
    });
    // GTK must not parse our own command line.
    app.run_with_args::<&str>(&[]).into()
}

/// Seconds between a close and the memory reading (lets GTK finish
/// destroying the windows and the decoding threads go idle).
const SETTLE: u64 = 3;

fn run_cycles(
    app: &gtk::Application,
    config: saver::SaverConfig,
    total: u32,
    seconds: u64,
    cycle: u32,
    hold: gio::ApplicationHoldGuard,
) {
    let weak_app = app.downgrade();
    let next_config = config.clone();
    let handle = saver::run(
        app,
        saver::RunOptions::new(config)
            .inhibit_shortcuts(false)
            .on_exit(move |_| {
                glib::timeout_add_seconds_local_once(SETTLE as u32, move || {
                    log::info!("after cycle {cycle}/{total}: {}", memory::describe());
                    let Some(app) = weak_app.upgrade() else {
                        return;
                    };
                    if cycle < total {
                        run_cycles(&app, next_config, total, seconds, cycle + 1, hold);
                    } else {
                        drop(hold);
                        app.quit();
                    }
                });
            }),
    );
    glib::timeout_add_seconds_local_once(seconds as u32, move || handle.dismiss());
}
