use std::process::ExitCode;

use clap::{Parser, Subcommand};
use gettextrs::gettext;

use yourscreensaver::settings::Settings;
use yourscreensaver::{i18n, APP_ID};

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
}

fn main() -> ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    i18n::init();

    let cli = Cli::parse();
    let settings = match Settings::new() {
        Ok(settings) => settings,
        Err(err) => {
            log::error!("{err:#}");
            return ExitCode::FAILURE;
        }
    };

    match cli.command.unwrap_or(Command::Prefs) {
        Command::Daemon => {
            log::info!(
                "{} (idle-minutes = {})",
                gettext("The idle daemon is not implemented yet."),
                settings.idle_minutes()
            );
        }
        Command::Preview { style } => {
            let style = style.unwrap_or_else(|| settings.style());
            log::info!(
                "{} (style = {style}, source = {:?})",
                gettext("The screensaver preview is not implemented yet."),
                settings.photo_source().config
            );
        }
        Command::Prefs => {
            log::info!(
                "{} ({APP_ID})",
                gettext("The preferences window is not implemented yet.")
            );
        }
    }
    ExitCode::SUCCESS
}
