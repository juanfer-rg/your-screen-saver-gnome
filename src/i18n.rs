//! gettext initialisation.

use std::path::PathBuf;

use gettextrs::{bind_textdomain_codeset, bindtextdomain, setlocale, textdomain, LocaleCategory};

use crate::GETTEXT_DOMAIN;

/// Locale directory used by installed packages.
pub const SYSTEM_LOCALEDIR: &str = "/usr/share/locale";

/// Environment variable that overrides the locale directory (used by `make run`
/// to load the `.mo` files compiled into `target/locale`).
pub const LOCALEDIR_ENV: &str = "YOURSCREENSAVER_LOCALEDIR";

/// Directory the translations are loaded from.
pub fn localedir() -> PathBuf {
    std::env::var_os(LOCALEDIR_ENV)
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(SYSTEM_LOCALEDIR))
}

/// Sets the locale from the environment and binds the `yourscreensaver`
/// domain. Failures are logged and ignored: the UI then falls back to English.
///
/// Call it once at the very start of `main`, before spawning threads.
pub fn init() {
    // SAFETY: setlocale is not thread-safe; this runs first thing in `main`,
    // before any other thread exists or reads the locale.
    unsafe {
        setlocale(LocaleCategory::LcAll, "");
    }
    let dir = localedir();
    if let Err(err) = bindtextdomain(GETTEXT_DOMAIN, &dir) {
        log::warn!("bindtextdomain({}) failed: {err}", dir.display());
    }
    if let Err(err) = bind_textdomain_codeset(GETTEXT_DOMAIN, "UTF-8") {
        log::warn!("bind_textdomain_codeset failed: {err}");
    }
    if let Err(err) = textdomain(GETTEXT_DOMAIN) {
        log::warn!("textdomain failed: {err}");
    }
}
