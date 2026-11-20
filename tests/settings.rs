//! Exercises the typed settings wrapper against the real schema, compiled into
//! a temporary directory and backed by memory (nothing touches dconf).

use std::path::{Path, PathBuf};
use std::process::Command;

use gio::prelude::*;
use tempfile::TempDir;
use yourscreensaver::settings::{keys, Settings, SourceMode, Speed};
use yourscreensaver::source::{SourceConfig, MAX_FILES};
use yourscreensaver::APP_ID;

fn settings() -> (TempDir, Settings) {
    let dir = TempDir::new().unwrap();
    let schema = format!("{}/data/{APP_ID}.gschema.xml", env!("CARGO_MANIFEST_DIR"));
    std::fs::copy(&schema, dir.path().join(format!("{APP_ID}.gschema.xml"))).unwrap();
    let status = Command::new("glib-compile-schemas")
        .arg("--strict")
        .arg(dir.path())
        .status()
        .expect("glib-compile-schemas must be installed");
    assert!(status.success());

    let source =
        gio::SettingsSchemaSource::from_directory(dir.path(), None, false).expect("schema source");
    let schema = source.lookup(APP_ID, false).expect("schema");
    let backend = gio::memory_settings_backend_new();
    let gio_settings = gio::Settings::new_full(&schema, Some(&backend), None);
    (dir, Settings::from_gio(gio_settings))
}

#[test]
fn defaults() {
    let (_dir, s) = settings();
    assert_eq!(s.source_mode(), SourceMode::Folder);
    assert_eq!(s.folder_path(), None);
    assert!(s.recursive());
    assert!(s.files().is_empty());
    assert_eq!(s.style(), "classic");
    assert!(s.shuffle());
    assert_eq!(s.speed(), Speed::Medium);
    assert_eq!(s.idle_minutes(), 5);
    assert!(!s.show_clock());
    assert!(s.clock_24h());
    assert!(!s.require_password());
    assert_eq!(s.password_grace_seconds(), 5);
}

#[test]
fn round_trips() {
    let (_dir, s) = settings();
    s.set_source_mode(SourceMode::Files).unwrap();
    s.set_folder_path(Path::new("/home/me/Fotos")).unwrap();
    s.set_recursive(false).unwrap();
    s.set_style("ken-burns").unwrap();
    s.set_shuffle(false).unwrap();
    s.set_speed(Speed::Fast).unwrap();
    s.set_idle_minutes(0).unwrap();
    s.set_show_clock(true).unwrap();
    s.set_clock_24h(false).unwrap();
    s.set_require_password(true).unwrap();
    s.set_password_grace_seconds(60).unwrap();

    assert_eq!(s.source_mode(), SourceMode::Files);
    assert_eq!(s.gio().string(keys::SOURCE_MODE), "files");
    assert_eq!(s.folder_path(), Some(PathBuf::from("/home/me/Fotos")));
    assert!(!s.recursive());
    assert_eq!(s.style(), "ken-burns");
    assert!(!s.shuffle());
    assert_eq!(s.speed(), Speed::Fast);
    assert_eq!(s.gio().string(keys::SPEED), Speed::Fast.nick());
    assert_eq!(s.idle_minutes(), 0);
    assert!(s.show_clock());
    assert!(!s.clock_24h());
    assert!(s.require_password());
    assert_eq!(s.password_grace_seconds(), 60);
}

#[test]
fn idle_minutes_is_clamped() {
    let (_dir, s) = settings();
    s.set_idle_minutes(500).unwrap();
    assert_eq!(s.idle_minutes(), 60);
}

#[test]
fn set_files_truncates_to_max() {
    let (_dir, s) = settings();
    let files: Vec<PathBuf> = (0..150)
        .map(|i| PathBuf::from(format!("/p/{i}.jpg")))
        .collect();
    assert!(s.set_files(&files).unwrap());
    assert_eq!(s.files(), files[..MAX_FILES]);

    assert!(!s.set_files(&files[..3]).unwrap());
    assert_eq!(s.files(), files[..3]);
}

#[test]
fn source_config_follows_mode() {
    let (_dir, s) = settings();
    s.set_folder_path(Path::new("/srv/photos")).unwrap();
    s.set_recursive(false).unwrap();
    assert_eq!(
        s.source_config(),
        SourceConfig::Folder {
            path: PathBuf::from("/srv/photos"),
            recursive: false
        }
    );

    s.set_source_mode(SourceMode::Files).unwrap();
    s.set_files(&[PathBuf::from("/a.jpg")]).unwrap();
    assert_eq!(
        s.source_config(),
        SourceConfig::Files(vec![PathBuf::from("/a.jpg")])
    );
    assert!(s.photo_source().shuffle);
}
