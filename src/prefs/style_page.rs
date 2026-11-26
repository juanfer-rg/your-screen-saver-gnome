//! "Style" page: the screensaver style, shuffle, speed and a preview.

use std::rc::Rc;

use adw::prelude::*;
use gettextrs::gettext;
use gtk::glib;

use super::logic::{style_label, STYLE_ORDER};
use crate::settings::{keys, Settings};
use crate::styles;

pub fn build(window: &adw::PreferencesWindow, settings: &Settings) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title(gettext("Style"))
        .icon_name("applications-graphics-symbolic")
        .build();

    // ---- Styles -------------------------------------------------------------
    let group = adw::PreferencesGroup::builder()
        .title(gettext("Style"))
        .build();
    let preview = gtk::Button::builder()
        .label(gettext("Preview"))
        .tooltip_text(gettext(
            "Show the screensaver now; move the mouse or press a key to stop it",
        ))
        .build();
    preview.add_css_class("suggested-action");
    group.set_header_suffix(Some(&preview));

    let mut checks: Vec<(&'static str, gtk::CheckButton)> = Vec::new();
    for &id in STYLE_ORDER {
        let Some((name, description)) = style_label(id) else {
            continue;
        };
        let check = gtk::CheckButton::builder()
            .valign(gtk::Align::Center)
            .build();
        if let Some((_, first)) = checks.first() {
            check.set_group(Some(first));
        }
        let row = adw::ActionRow::builder()
            .title(name)
            .subtitle(description)
            .build();
        row.add_prefix(&check);
        row.set_activatable_widget(Some(&check));
        group.add(&row);
        let settings = settings.clone();
        check.connect_toggled(move |check| {
            if check.is_active() && styles::normalize_id(&settings.style()) != id {
                if let Err(err) = settings.set_style(id) {
                    log::warn!("{err:#}");
                }
            }
        });
        checks.push((id, check));
    }
    let checks = Rc::new(checks);
    let sync = {
        let settings = settings.clone();
        let checks = checks.clone();
        move || {
            let current = styles::resolve(&settings.style());
            for (id, check) in checks.iter() {
                if *id == current && !check.is_active() {
                    check.set_active(true);
                }
            }
        }
    };
    sync();
    settings
        .gio()
        .connect_changed(Some(keys::STYLE), move |_, _| sync());
    page.add(&group);

    // ---- Options ------------------------------------------------------------
    let options = adw::PreferencesGroup::new();
    let shuffle = adw::SwitchRow::builder()
        .title(gettext("Shuffle photos"))
        .build();
    settings
        .gio()
        .bind(keys::SHUFFLE, &shuffle, "active")
        .build();
    options.add(&shuffle);
    let speed = adw::ComboRow::builder()
        .title(gettext("Speed"))
        .model(&gtk::StringList::new(&[
            &gettext("Slow"),
            &gettext("Medium"),
            &gettext("Fast"),
        ]))
        .build();
    super::bind_enum_combo(settings, keys::SPEED, &speed);
    options.add(&speed);
    page.add(&options);

    // ---- Preview ------------------------------------------------------------
    let window = window.downgrade();
    preview.connect_clicked(move |button| {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let Some(process) = super::spawn(&[exe.as_os_str(), "preview".as_ref()]) else {
            if let Some(window) = window.upgrade() {
                super::toast(&window, &gettext("The preview could not be started."));
            }
            return;
        };
        button.set_sensitive(false);
        let button = button.downgrade();
        glib::spawn_future_local(async move {
            let _ = process.wait_future().await;
            if let Some(button) = button.upgrade() {
                button.set_sensitive(true);
            }
        });
    });
    page
}
