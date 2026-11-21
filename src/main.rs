use std::process::ExitCode;

use clap::{Parser, Subcommand};
use gettextrs::gettext;

use gtk::gio;
use gtk::prelude::*;
use yourscreensaver::settings::Settings;
use yourscreensaver::shell_ext::{self, ShellExtensions};
use yourscreensaver::{daemon, i18n, saver, APP_ID};

/// macOS-style photo screensaver for GNOME.
#[derive(Debug, Parser)]
#[command(name = "yourscreensaver", version, about)]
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
        Command::Daemon => return daemon::run(settings),
        Command::Preview { style } => return preview(&settings, style),
        Command::Helper { .. } => unreachable!("handled above"),
        Command::Prefs => {
            log::info!(
                "{} ({APP_ID})",
                gettext("The preferences window is not implemented yet.")
            );
        }
    }
    ExitCode::SUCCESS
}

/// `yourscreensaver helper [--enable]`: prints the helper extension's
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

/// `yourscreensaver preview [--style ID]`: shows the screensaver with the
/// current settings (or the given style) and exits when it is dismissed.
fn preview(settings: &Settings, style: Option<String>) -> ExitCode {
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
        let quit = app.downgrade();
        saver::run(
            app,
            saver::RunOptions::new(config).on_exit(move |_| {
                if let Some(app) = quit.upgrade() {
                    app.quit();
                }
            }),
        );
    });
    // GTK must not parse our own command line.
    app.run_with_args::<&str>(&[]).into()
}
