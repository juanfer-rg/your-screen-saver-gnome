//! Widget ↔ GSettings tests. They need a display and the compiled schema:
//! `GSETTINGS_SCHEMA_DIR=data cargo test --lib -- --ignored --test-threads=1 prefs`.

use adw::prelude::*;
use gtk::{gio, glib};

use super::{general_page, source_page, style_page};
use crate::settings::{keys, Settings, SourceMode, Speed};

fn descendants(root: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut out = vec![root.clone()];
    let mut child = root.first_child();
    while let Some(widget) = child {
        out.extend(descendants(&widget));
        child = widget.next_sibling();
    }
    out
}

fn find<T: IsA<gtk::Widget>>(root: &gtk::Widget, pred: impl Fn(&T) -> bool) -> T {
    descendants(root)
        .into_iter()
        .filter_map(|w| w.downcast::<T>().ok())
        .find(|w| pred(w))
        .expect("widget not found")
}

fn row<T: IsA<adw::PreferencesRow> + IsA<gtk::Widget>>(root: &gtk::Widget, title: &str) -> T {
    find::<T>(root, |row| row.title() == title)
}

fn iterate() {
    let ctx = glib::MainContext::default();
    for _ in 0..50 {
        ctx.iteration(false);
    }
}

#[test]
#[ignore = "needs a display"]
fn prefs_controls_write_gsettings() {
    gtk::init().expect("no display");
    adw::init().expect("no libadwaita");
    let backend = gio::memory_settings_backend_new();
    let settings = Settings::from_gio(gio::Settings::with_backend(crate::APP_ID, &backend));
    let window = adw::PreferencesWindow::new();
    let pages = [
        source_page::build(&window, &settings),
        style_page::build(&window, &settings),
        general_page::build(&window, &settings),
    ];
    for page in &pages {
        window.add(page);
    }
    let [source, style, general] = pages.map(|p| p.upcast::<gtk::Widget>());

    // Source.
    row::<adw::ComboRow>(&source, "Show photos from").set_selected(1);
    assert_eq!(settings.source_mode(), SourceMode::Files);
    settings.set_source_mode(SourceMode::Folder).unwrap();
    iterate();
    assert_eq!(
        row::<adw::ComboRow>(&source, "Show photos from").selected(),
        0
    );
    let recursive = row::<adw::SwitchRow>(&source, "Include subfolders");
    recursive.set_active(!recursive.is_active());
    assert_eq!(settings.recursive(), recursive.is_active());

    // Style.
    let check = find::<gtk::CheckButton>(&style, |c| {
        c.ancestor(adw::ActionRow::static_type())
            .and_downcast::<adw::ActionRow>()
            .is_some_and(|row| row.title() == "Vintage Prints")
    });
    check.set_active(true);
    assert_eq!(settings.style(), "vintage_prints");
    settings.set_style("ken-burns").unwrap();
    iterate();
    assert!(!check.is_active());
    row::<adw::ComboRow>(&style, "Speed").set_selected(2);
    assert_eq!(settings.speed(), Speed::Fast);
    let shuffle = row::<adw::SwitchRow>(&style, "Shuffle photos");
    shuffle.set_active(!shuffle.is_active());
    assert_eq!(settings.shuffle(), shuffle.is_active());

    // General.
    let minutes = row::<adw::SpinRow>(&general, "Start after (minutes)");
    minutes.set_value(12.0);
    assert_eq!(settings.idle_minutes(), 12);
    minutes.set_value(0.0);
    assert_eq!(settings.idle_minutes(), 0);
    settings.set_idle_minutes(7).unwrap();
    iterate();
    assert_eq!(minutes.value(), 7.0);
    row::<adw::SwitchRow>(&general, "Show clock").set_active(true);
    assert!(settings.show_clock());
    row::<adw::SwitchRow>(&general, "24-hour format").set_active(false);
    assert!(!settings.clock_24h());
    row::<adw::SwitchRow>(&general, "Require password").set_active(true);
    assert!(settings.require_password());
    row::<adw::SpinRow>(&general, "Grace period (seconds)").set_value(30.0);
    assert_eq!(settings.password_grace_seconds(), 30);

    // Files: 120 stored by hand → 100 listed.
    let many: Vec<String> = (0..120).map(|i| format!("/nope/{i}.jpg")).collect();
    let refs: Vec<&str> = many.iter().map(String::as_str).collect();
    settings
        .gio()
        .set_strv(keys::FILES, refs.as_slice())
        .unwrap();
    settings.set_source_mode(SourceMode::Files).unwrap();
    iterate();
    // The photo rows are the only ones with a "Remove" button.
    let removes = descendants(&source)
        .into_iter()
        .filter_map(|w| w.downcast::<gtk::Button>().ok())
        .filter(|b| b.tooltip_text().as_deref() == Some("Remove"))
        .count();
    assert_eq!(removes, 100);
    window.destroy();
}
