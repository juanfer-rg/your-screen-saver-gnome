//! YourScreenSaver: a macOS-style photo screensaver for GNOME.
//!
//! The library holds everything that can be tested without a display; the
//! `your-screen-saver` binary (`src/main.rs`) wires it to the CLI.

pub mod daemon;
pub mod i18n;
pub mod loader;
pub mod memory;
pub mod prefs;
pub mod saver;
pub mod settings;
pub mod shell_ext;
pub mod source;
pub mod styles;

/// Application ID, also the GSettings schema ID and the Wayland `app_id`.
pub const APP_ID: &str = "io.github.juanfer_rg.YourScreenSaver";

/// gettext domain (`.mo` files are `<localedir>/<lang>/LC_MESSAGES/yourscreensaver.mo`).
pub const GETTEXT_DOMAIN: &str = "yourscreensaver";
