//! Preferences window (`your-screen-saver prefs`): Source, Style and General
//! pages, every control bound live to GSettings.

mod general_page;
pub mod logic;
mod source_page;
mod style_page;
pub mod thumbnails;
#[cfg(test)]
mod ui_tests;

use std::process::ExitCode;

use adw::prelude::*;
use gettextrs::gettext;
use gtk::{gio, glib};

use crate::settings::Settings;
use crate::APP_ID;

/// Runs the preferences application until its window is closed.
pub fn run(settings: Settings) -> ExitCode {
    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_activate(move |app| {
        if let Some(window) = app.active_window() {
            window.present();
            return;
        }
        build_window(app, &settings).present();
    });
    // GTK must not parse our own command line.
    app.run_with_args::<&str>(&[]).into()
}

fn build_window(app: &adw::Application, settings: &Settings) -> adw::PreferencesWindow {
    gtk::Window::set_default_icon_name(APP_ID);
    let window = adw::PreferencesWindow::builder()
        .application(app)
        .title(gettext("Your Screen Saver"))
        .icon_name(APP_ID)
        .default_width(640)
        .default_height(720)
        .search_enabled(false)
        .build();
    window.add(&source_page::build(&window, settings));
    window.add(&style_page::build(&window, settings));
    window.add(&general_page::build(&window, settings));
    window
}

/// Binds an enum key to a combo row whose items follow the enum's values.
pub(crate) fn bind_enum_combo(settings: &Settings, key: &'static str, row: &adw::ComboRow) {
    let gio = settings.gio();
    row.set_selected(gio.enum_(key).max(0) as u32);
    let s = gio.clone();
    row.connect_selected_notify(move |row| {
        let value = row.selected() as i32;
        if s.enum_(key) != value {
            if let Err(err) = s.set_enum(key, value) {
                log::warn!("{key}: {err}");
            }
        }
    });
    let row = row.downgrade();
    gio.connect_changed(Some(key), move |s, key| {
        if let Some(row) = row.upgrade() {
            let value = s.enum_(key).max(0) as u32;
            if row.selected() != value {
                row.set_selected(value);
            }
        }
    });
}

/// Runs `argv` without waiting for it; logs a failure to start it.
pub(crate) fn spawn(argv: &[&std::ffi::OsStr]) -> Option<gio::Subprocess> {
    match gio::Subprocess::newv(argv, gio::SubprocessFlags::NONE) {
        Ok(process) => Some(process),
        Err(err) => {
            log::warn!("cannot run {:?}: {err}", argv.first());
            None
        }
    }
}

/// Shows a toast in the preferences window.
pub(crate) fn toast(window: &adw::PreferencesWindow, text: &str) {
    window.add_toast(
        adw::Toast::builder()
            .title(glib::markup_escape_text(text))
            .timeout(4)
            .build(),
    );
}
