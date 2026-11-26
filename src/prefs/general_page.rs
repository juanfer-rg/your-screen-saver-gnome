//! "General" page: when to start, clock, password, and warnings about
//! GNOME's own screen blanking and the helper extension.

use std::rc::Rc;

use adw::prelude::*;
use futures_util::StreamExt;
use gettextrs::gettext;
use gtk::{gio, glib};

use super::logic::blanks_before_saver;
use crate::settings::{keys, Settings, MAX_IDLE_MINUTES};
use crate::shell_ext::{HelperStatus, ShellExtensions};

const GNOME_SESSION_SCHEMA: &str = "org.gnome.desktop.session";
const IDLE_DELAY: &str = "idle-delay";

pub fn build(window: &adw::PreferencesWindow, settings: &Settings) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title(gettext("General"))
        .icon_name("preferences-system-symbolic")
        .build();

    // ---- Start ----------------------------------------------------------------
    let start = adw::PreferencesGroup::builder()
        .title(gettext("Start"))
        .build();
    let minutes = adw::SpinRow::with_range(0.0, MAX_IDLE_MINUTES as f64, 1.0);
    minutes.set_title(&gettext("Start after (minutes)"));
    minutes.set_subtitle(&gettext(
        "Minutes without using the computer; 0 means never",
    ));
    minutes.set_numeric(true);
    minutes.set_snap_to_ticks(true);
    minutes.connect_output(|row| {
        if row.value() < 0.5 {
            row.set_text(&gettext("Never"));
            true
        } else {
            false
        }
    });
    settings
        .gio()
        .bind(keys::IDLE_MINUTES, &minutes, "value")
        .build();
    start.add(&minutes);
    start.add(&idle_delay_warning(settings));
    page.add(&start);

    // ---- Clock ----------------------------------------------------------------
    let clock = adw::PreferencesGroup::builder()
        .title(gettext("Clock"))
        .build();
    let show_clock = adw::SwitchRow::builder()
        .title(gettext("Show clock"))
        .build();
    settings
        .gio()
        .bind(keys::SHOW_CLOCK, &show_clock, "active")
        .build();
    let clock_24h = adw::SwitchRow::builder()
        .title(gettext("24-hour format"))
        .build();
    settings
        .gio()
        .bind(keys::CLOCK_24H, &clock_24h, "active")
        .build();
    show_clock
        .bind_property("active", &clock_24h, "sensitive")
        .sync_create()
        .build();
    clock.add(&show_clock);
    clock.add(&clock_24h);
    page.add(&clock);

    // ---- Security -------------------------------------------------------------
    let security = adw::PreferencesGroup::builder()
        .title(gettext("Security"))
        .build();
    let password = adw::SwitchRow::builder()
        .title(gettext("Require password"))
        .subtitle(gettext(
            "Lock the session when the screensaver is dismissed",
        ))
        .build();
    settings
        .gio()
        .bind(keys::REQUIRE_PASSWORD, &password, "active")
        .build();
    let grace = adw::SpinRow::with_range(0.0, 3600.0, 5.0);
    grace.set_title(&gettext("Grace period (seconds)"));
    grace.set_subtitle(&gettext("Dismissing it sooner than this does not lock"));
    grace.set_numeric(true);
    settings
        .gio()
        .bind(keys::PASSWORD_GRACE_SECONDS, &grace, "value")
        .build();
    password
        .bind_property("active", &grace, "sensitive")
        .sync_create()
        .build();
    security.add(&password);
    security.add(&grace);
    page.add(&security);

    // ---- Helper extension ----------------------------------------------------
    page.add(&helper_group(window, settings));
    page
}

/// Warning shown when GNOME blanks the screen before the screensaver starts.
fn idle_delay_warning(settings: &Settings) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(gettext("The screen turns off first"))
        .visible(false)
        .build();
    row.add_css_class("warning");
    row.add_prefix(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
    let open = gtk::Button::builder()
        .label(gettext("Power Settings"))
        .valign(gtk::Align::Center)
        .build();
    open.connect_clicked(|_| {
        super::spawn(&["gnome-control-center".as_ref(), "power".as_ref()]);
    });
    row.add_suffix(&open);

    let Some(gnome) = gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(GNOME_SESSION_SCHEMA, true))
        .filter(|schema| schema.has_key(IDLE_DELAY))
        .map(|_| gio::Settings::new(GNOME_SESSION_SCHEMA))
    else {
        return row;
    };
    let update = {
        let row = row.downgrade();
        let gnome = gnome.clone();
        let settings = settings.clone();
        move || {
            let Some(row) = row.upgrade() else { return };
            let delay = gnome.uint(IDLE_DELAY);
            let minutes = settings.idle_minutes();
            row.set_visible(blanks_before_saver(delay, minutes));
            row.set_subtitle(
                &gettext(
                    "GNOME turns the screen off after {gnome} min, before the screensaver \
                     starts after {saver} min. Raise “Screen Blank” in Power settings.",
                )
                .replace("{gnome}", &(delay / 60).max(1).to_string())
                .replace("{saver}", &minutes.to_string()),
            );
        }
    };
    update();
    let update = Rc::new(update);
    {
        let update = update.clone();
        settings
            .gio()
            .connect_changed(Some(keys::IDLE_MINUTES), move |_, _| update());
    }
    gnome.connect_changed(Some(IDLE_DELAY), move |_, _| update());
    // Keep the GNOME settings object (and its signal) alive with the row.
    unsafe { row.set_data("gnome-session-settings", gnome) };
    row
}

/// State of the helper extension, with an "Enable" button. Hidden when
/// GNOME Shell does not answer (another desktop).
fn helper_group(window: &adw::PreferencesWindow, settings: &Settings) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(gettext("GNOME Shell"))
        .visible(false)
        .build();
    let row = adw::ActionRow::builder()
        .title(gettext("Helper extension"))
        .build();
    let icon = gtk::Image::new();
    row.add_prefix(&icon);
    let enable = gtk::Button::builder()
        .label(gettext("Enable"))
        .valign(gtk::Align::Center)
        .visible(false)
        .build();
    enable.add_css_class("suggested-action");
    row.add_suffix(&enable);
    group.add(&row);

    let show = {
        let group = group.downgrade();
        let row = row.downgrade();
        let enable = enable.downgrade();
        move |status: &HelperStatus| {
            let (Some(group), Some(row), Some(enable)) =
                (group.upgrade(), row.upgrade(), enable.upgrade())
            else {
                return;
            };
            group.set_visible(true);
            let active = status.is_active() && status.user_extensions_enabled;
            let (icon_name, text) = if active {
                (
                    "emblem-ok-symbolic",
                    gettext("Active: the screensaver shows above every window."),
                )
            } else if status.needs_relogin() {
                (
                    "dialog-warning-symbolic",
                    gettext("Log out and back in so GNOME loads it; until then the screensaver may open behind other windows."),
                )
            } else if !status.user_extensions_enabled {
                (
                    "dialog-warning-symbolic",
                    gettext("GNOME extensions are switched off; the screensaver may open behind other windows."),
                )
            } else if status.error.is_some() {
                (
                    "dialog-error-symbolic",
                    gettext("It failed to start; the screensaver may open behind other windows."),
                )
            } else {
                (
                    "dialog-warning-symbolic",
                    gettext("Not enabled; the screensaver may open behind other windows."),
                )
            };
            icon.set_icon_name(Some(icon_name));
            row.set_subtitle(&text);
            if active {
                row.remove_css_class("warning");
            } else {
                row.add_css_class("warning");
            }
            enable.set_visible(!active && status.can_enable());
        }
    };
    let show = Rc::new(show);

    let window = window.downgrade();
    let settings = settings.clone();
    glib::spawn_future_local(async move {
        let shell = match ShellExtensions::session().await {
            Ok(shell) => shell,
            Err(err) => return log::info!("helper extension: {err:#}"),
        };
        let mut status = match shell.helper_status().await {
            Ok(status) => status,
            Err(err) => return log::info!("helper extension: {err:#}"),
        };
        // First run (installation step 4): enable it once, without touching
        // GNOME's global "Extensions" switch.
        // An older installed schema may lack the key (GIO aborts on unknown keys).
        let has_key = settings
            .gio()
            .settings_schema()
            .is_some_and(|schema| schema.has_key(keys::HELPER_AUTO_ENABLED));
        if has_key && !settings.gio().boolean(keys::HELPER_AUTO_ENABLED) {
            if status.can_enable() && status.user_extensions_enabled && !status.is_active() {
                match shell.enable_helper().await {
                    Ok(new) => status = new,
                    Err(err) => log::warn!("{err:#}"),
                }
            }
            if !status.needs_relogin() {
                let _ = settings.gio().set_boolean(keys::HELPER_AUTO_ENABLED, true);
            }
        }
        show(&status);

        let shell_for_button = shell.clone();
        let show_for_button = show.clone();
        enable.connect_clicked(move |button| {
            let shell = shell_for_button.clone();
            let show = show_for_button.clone();
            let window = window.clone();
            button.set_sensitive(false);
            let button = button.downgrade();
            glib::spawn_future_local(async move {
                let result = async {
                    let status = shell.helper_status().await?;
                    if !status.user_extensions_enabled {
                        shell.enable_user_extensions().await?;
                    }
                    shell.enable_helper().await
                }
                .await;
                match result {
                    Ok(status) => show(&status),
                    Err(err) => {
                        log::warn!("{err:#}");
                        if let Some(window) = window.upgrade() {
                            super::toast(&window, &gettext("The extension could not be enabled."));
                        }
                    }
                }
                if let Some(button) = button.upgrade() {
                    button.set_sensitive(true);
                }
            });
        });

        match shell.helper_changes().await {
            Ok(changes) => {
                let mut changes = std::pin::pin!(changes);
                while let Some(status) = changes.next().await {
                    show(&status);
                }
            }
            Err(err) => log::debug!("helper changes: {err:#}"),
        }
    });
    group
}
