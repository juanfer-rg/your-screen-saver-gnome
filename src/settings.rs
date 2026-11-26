//! Typed wrapper over the `io.github.juanfer_rg.YourScreenSaver` GSettings schema.
//!
//! During development the schema does not need to be installed: point
//! `GSETTINGS_SCHEMA_DIR` at a directory holding the compiled schema (the
//! Makefile compiles `data/` and exports it), or run `make install-dev`.

use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use gio::prelude::*;

use crate::source::{PhotoSource, SourceConfig, MAX_FILES};
use crate::APP_ID;

/// Key names, for `connect_changed`, `bind` and `gsettings`.
pub mod keys {
    pub const SOURCE_MODE: &str = "source-mode";
    pub const FOLDER_PATH: &str = "folder-path";
    pub const RECURSIVE: &str = "recursive";
    pub const FILES: &str = "files";
    pub const STYLE: &str = "style";
    pub const SHUFFLE: &str = "shuffle";
    pub const SPEED: &str = "speed";
    pub const IDLE_MINUTES: &str = "idle-minutes";
    pub const SHOW_CLOCK: &str = "show-clock";
    pub const CLOCK_24H: &str = "clock-24h";
    pub const REQUIRE_PASSWORD: &str = "require-password";
    pub const PASSWORD_GRACE_SECONDS: &str = "password-grace-seconds";
    pub const HELPER_AUTO_ENABLED: &str = "helper-auto-enabled";
}

/// Upper bound of `idle-minutes` in the schema.
pub const MAX_IDLE_MINUTES: u32 = 60;

/// `source-mode` values. The discriminants match the schema enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SourceMode {
    #[default]
    Folder = 0,
    Files = 1,
}

impl SourceMode {
    pub fn from_value(value: i32) -> Self {
        match value {
            1 => Self::Files,
            _ => Self::Folder,
        }
    }

    /// Nick used in the schema (`gsettings set … source-mode folder`).
    pub fn nick(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::Files => "files",
        }
    }
}

/// `speed` values. The discriminants match the schema enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Speed {
    Slow = 0,
    #[default]
    Medium = 1,
    Fast = 2,
}

impl Speed {
    pub const ALL: [Speed; 3] = [Speed::Slow, Speed::Medium, Speed::Fast];

    pub fn from_value(value: i32) -> Self {
        match value {
            0 => Self::Slow,
            2 => Self::Fast,
            _ => Self::Medium,
        }
    }

    pub fn nick(self) -> &'static str {
        match self {
            Self::Slow => "slow",
            Self::Medium => "medium",
            Self::Fast => "fast",
        }
    }

    /// Multiplier for animation speed (medium = 1.0). Durations divide by it.
    pub fn factor(self) -> f64 {
        match self {
            Self::Slow => 0.6,
            Self::Medium => 1.0,
            Self::Fast => 1.6,
        }
    }
}

/// Typed access to the application's settings. Cheap to clone (it wraps a
/// reference-counted `gio::Settings`).
#[derive(Debug, Clone)]
pub struct Settings {
    inner: gio::Settings,
}

impl Settings {
    /// Opens the settings, failing with a helpful message if the schema is not
    /// installed (instead of aborting like `gio::Settings::new` does).
    pub fn new() -> Result<Self> {
        let installed = gio::SettingsSchemaSource::default()
            .and_then(|source| source.lookup(APP_ID, true))
            .is_some();
        if !installed {
            bail!(
                "GSettings schema {APP_ID} not found; run `make install-dev`, or set \
                 GSETTINGS_SCHEMA_DIR to a directory with the compiled schema"
            );
        }
        Ok(Self {
            inner: gio::Settings::new(APP_ID),
        })
    }

    /// Wraps an existing `gio::Settings` for this schema (e.g. one created
    /// with a memory backend in tests).
    pub fn from_gio(inner: gio::Settings) -> Self {
        Self { inner }
    }

    /// The underlying `gio::Settings`, for `bind`, `connect_changed`, etc.
    pub fn gio(&self) -> &gio::Settings {
        &self.inner
    }

    // ---- Source -------------------------------------------------------------

    pub fn source_mode(&self) -> SourceMode {
        SourceMode::from_value(self.inner.enum_(keys::SOURCE_MODE))
    }

    pub fn set_source_mode(&self, mode: SourceMode) -> Result<()> {
        self.inner
            .set_enum(keys::SOURCE_MODE, mode as i32)
            .context(keys::SOURCE_MODE)
    }

    /// The configured folder, or `None` if unset.
    pub fn folder_path(&self) -> Option<PathBuf> {
        let path = self.inner.string(keys::FOLDER_PATH);
        (!path.is_empty()).then(|| PathBuf::from(path.as_str()))
    }

    /// The configured folder, falling back to the user's Pictures folder
    /// (then to the home folder).
    pub fn effective_folder(&self) -> PathBuf {
        self.folder_path()
            .or_else(|| glib::user_special_dir(glib::UserDirectory::Pictures))
            .unwrap_or_else(glib::home_dir)
    }

    pub fn set_folder_path(&self, path: &Path) -> Result<()> {
        self.inner
            .set_string(keys::FOLDER_PATH, &path.to_string_lossy())
            .context(keys::FOLDER_PATH)
    }

    pub fn recursive(&self) -> bool {
        self.inner.boolean(keys::RECURSIVE)
    }

    pub fn set_recursive(&self, recursive: bool) -> Result<()> {
        self.inner
            .set_boolean(keys::RECURSIVE, recursive)
            .context(keys::RECURSIVE)
    }

    /// Hand-picked photos (at most [`MAX_FILES`], even if the stored list is
    /// longer because it was edited by hand).
    pub fn files(&self) -> Vec<PathBuf> {
        self.inner
            .strv(keys::FILES)
            .iter()
            .take(MAX_FILES)
            .map(|path| PathBuf::from(path.as_str()))
            .collect()
    }

    /// Stores the hand-picked photos, keeping only the first [`MAX_FILES`].
    /// Returns `true` if the list had to be truncated (so the UI can warn).
    pub fn set_files(&self, files: &[PathBuf]) -> Result<bool> {
        let truncated = files.len() > MAX_FILES;
        let paths: Vec<String> = files
            .iter()
            .take(MAX_FILES)
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
        self.inner
            .set_strv(keys::FILES, refs.as_slice())
            .context(keys::FILES)?;
        Ok(truncated)
    }

    /// The photo source described by the current settings.
    pub fn source_config(&self) -> SourceConfig {
        match self.source_mode() {
            SourceMode::Folder => SourceConfig::Folder {
                path: self.effective_folder(),
                recursive: self.recursive(),
            },
            SourceMode::Files => SourceConfig::Files(self.files()),
        }
    }

    /// [`Self::source_config`] plus the shuffle preference.
    pub fn photo_source(&self) -> PhotoSource {
        PhotoSource::new(self.source_config(), self.shuffle())
    }

    // ---- Style --------------------------------------------------------------

    pub fn style(&self) -> String {
        self.inner.string(keys::STYLE).into()
    }

    pub fn set_style(&self, style: &str) -> Result<()> {
        self.inner
            .set_string(keys::STYLE, style)
            .context(keys::STYLE)
    }

    pub fn shuffle(&self) -> bool {
        self.inner.boolean(keys::SHUFFLE)
    }

    pub fn set_shuffle(&self, shuffle: bool) -> Result<()> {
        self.inner
            .set_boolean(keys::SHUFFLE, shuffle)
            .context(keys::SHUFFLE)
    }

    pub fn speed(&self) -> Speed {
        Speed::from_value(self.inner.enum_(keys::SPEED))
    }

    pub fn set_speed(&self, speed: Speed) -> Result<()> {
        self.inner
            .set_enum(keys::SPEED, speed as i32)
            .context(keys::SPEED)
    }

    // ---- General ------------------------------------------------------------

    /// Minutes of inactivity before starting; 0 means never.
    pub fn idle_minutes(&self) -> u32 {
        self.inner.uint(keys::IDLE_MINUTES)
    }

    /// Clamped to `0..=60`.
    pub fn set_idle_minutes(&self, minutes: u32) -> Result<()> {
        self.inner
            .set_uint(keys::IDLE_MINUTES, minutes.min(MAX_IDLE_MINUTES))
            .context(keys::IDLE_MINUTES)
    }

    pub fn show_clock(&self) -> bool {
        self.inner.boolean(keys::SHOW_CLOCK)
    }

    pub fn set_show_clock(&self, show: bool) -> Result<()> {
        self.inner
            .set_boolean(keys::SHOW_CLOCK, show)
            .context(keys::SHOW_CLOCK)
    }

    pub fn clock_24h(&self) -> bool {
        self.inner.boolean(keys::CLOCK_24H)
    }

    pub fn set_clock_24h(&self, clock_24h: bool) -> Result<()> {
        self.inner
            .set_boolean(keys::CLOCK_24H, clock_24h)
            .context(keys::CLOCK_24H)
    }

    pub fn require_password(&self) -> bool {
        self.inner.boolean(keys::REQUIRE_PASSWORD)
    }

    pub fn set_require_password(&self, require: bool) -> Result<()> {
        self.inner
            .set_boolean(keys::REQUIRE_PASSWORD, require)
            .context(keys::REQUIRE_PASSWORD)
    }

    pub fn password_grace_seconds(&self) -> u32 {
        self.inner.uint(keys::PASSWORD_GRACE_SECONDS)
    }

    /// Clamped to the schema range (`0..=3600`).
    pub fn set_password_grace_seconds(&self, seconds: u32) -> Result<()> {
        self.inner
            .set_uint(keys::PASSWORD_GRACE_SECONDS, seconds.min(3600))
            .context(keys::PASSWORD_GRACE_SECONDS)
    }
}
