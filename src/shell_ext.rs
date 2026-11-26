//! The helper GNOME Shell extension (`helper-extension/`): querying and
//! enabling it through `org.gnome.Shell.Extensions`.
//!
//! On Wayland, Mutter does not let a window opened without user interaction
//! (by the idle daemon) take the focus, so the screensaver would open below
//! the active window. The helper only raises and focuses the screensaver
//! windows. The preferences (Stage 4) and the first start use this module to
//! show its state and enable it; the daemon only warns when it is inactive.
//!
//! GNOME Shell only discovers new extensions at login, so right after the
//! package is installed the helper is unknown ([`HelperStatus::state`] is
//! `None`) until the user logs out and back in.
//!
//! All calls are async (zbus); from GTK code run them with
//! `glib::spawn_future_local`.

use std::collections::HashMap;

use anyhow::{Context, Result};
use futures_util::{Stream, StreamExt};
use zbus::OwnedVariant;

/// UUID of the helper extension (directory name and `metadata.json`).
pub const HELPER_UUID: &str = "yourscreensaver-helper@juanfer-rg.github.io";

#[zbus::proxy(
    interface = "org.gnome.Shell.Extensions",
    default_service = "org.gnome.Shell.Extensions",
    default_path = "/org/gnome/Shell/Extensions"
)]
trait ShellExtensionsApi {
    fn get_extension_info(&self, uuid: &str) -> zbus::Result<HashMap<String, OwnedVariant>>;
    fn enable_extension(&self, uuid: &str) -> zbus::Result<bool>;
    #[zbus(signal)]
    fn extension_state_changed(
        &self,
        uuid: &str,
        state: HashMap<String, OwnedVariant>,
    ) -> zbus::Result<()>;
    #[zbus(property)]
    fn user_extensions_enabled(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_user_extensions_enabled(&self, enabled: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn shell_version(&self) -> zbus::Result<String>;
}

/// `ExtensionState` from GNOME Shell's `extensionUtils.js` (same numbers in
/// GNOME 46–50; 46 calls Active/Inactive "ENABLED"/"DISABLED").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtensionState {
    Active,
    Inactive,
    Error,
    /// `shell-version` in `metadata.json` does not list this GNOME version.
    OutOfDate,
    Downloading,
    Initialized,
    Deactivating,
    Activating,
    Uninstalled,
    Unknown(u32),
}

impl ExtensionState {
    pub fn from_value(value: u32) -> Self {
        match value {
            1 => Self::Active,
            2 => Self::Inactive,
            3 => Self::Error,
            4 => Self::OutOfDate,
            5 => Self::Downloading,
            6 => Self::Initialized,
            7 => Self::Deactivating,
            8 => Self::Activating,
            99 => Self::Uninstalled,
            other => Self::Unknown(other),
        }
    }
}

/// What GNOME Shell reports about the helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperStatus {
    /// `None`: GNOME Shell does not know it (not installed, or installed
    /// after this login: log out and back in).
    pub state: Option<ExtensionState>,
    /// In the user's list of enabled extensions.
    pub enabled: bool,
    /// Error message when [`ExtensionState::Error`].
    pub error: Option<String>,
    /// GNOME's global "Extensions" switch (`UserExtensionsEnabled`). When
    /// off, no user extension runs; the helper installed by the package
    /// (a system extension) is affected too.
    pub user_extensions_enabled: bool,
}

impl HelperStatus {
    /// Parses a `GetExtensionInfo` reply (`a{sv}`, empty when unknown).
    pub fn from_info(info: &HashMap<String, OwnedVariant>, user_extensions_enabled: bool) -> Self {
        // `state` and `type` are doubles on the bus.
        let state = info
            .get("state")
            .and_then(|v| f64::try_from(v).ok())
            .map(|v| ExtensionState::from_value(v as u32));
        let enabled = info
            .get("enabled")
            .and_then(|v| bool::try_from(v).ok())
            // Older shells may not send `enabled`.
            .unwrap_or(state == Some(ExtensionState::Active));
        let error = info
            .get("error")
            .and_then(|v| <&str>::try_from(v).ok())
            .filter(|e| !e.is_empty())
            .map(str::to_owned);
        Self {
            state,
            enabled,
            error,
            user_extensions_enabled,
        }
    }

    /// Running now: the screensaver will be raised and focused.
    pub fn is_active(&self) -> bool {
        self.state == Some(ExtensionState::Active)
    }

    /// GNOME Shell has not seen it yet: a new login is needed.
    pub fn needs_relogin(&self) -> bool {
        self.state.is_none() || self.state == Some(ExtensionState::Uninstalled)
    }

    /// [`ShellExtensions::enable_helper`] can make it active (after
    /// [`ShellExtensions::enable_user_extensions`] if that switch is off).
    pub fn can_enable(&self) -> bool {
        matches!(
            self.state,
            Some(ExtensionState::Inactive | ExtensionState::Initialized)
        ) || (!self.user_extensions_enabled && self.state.is_some() && !self.is_active())
    }

    /// Short English description for logs.
    pub fn describe(&self) -> String {
        if self.is_active() && self.user_extensions_enabled {
            return "active".into();
        }
        if self.needs_relogin() {
            return "not loaded by GNOME Shell: is it installed? log out and back in".into();
        }
        let mut text = format!("{:?}", self.state.unwrap_or(ExtensionState::Unknown(0)));
        if !self.enabled {
            text.push_str(", not enabled");
        }
        if !self.user_extensions_enabled {
            text.push_str(", user extensions are switched off");
        }
        if let Some(error) = &self.error {
            text.push_str(": ");
            text.push_str(error);
        }
        text
    }
}

/// Client of `org.gnome.Shell.Extensions`. Cheap to clone.
#[derive(Debug, Clone)]
pub struct ShellExtensions {
    proxy: ShellExtensionsApiProxy<'static>,
}

impl ShellExtensions {
    /// On an existing connection (e.g. the daemon's).
    pub async fn new(conn: &zbus::Connection) -> Result<Self> {
        let proxy = ShellExtensionsApiProxy::new(conn)
            .await
            .context("cannot reach org.gnome.Shell.Extensions")?;
        Ok(Self { proxy })
    }

    /// On a new session bus connection.
    pub async fn session() -> Result<Self> {
        let conn = zbus::Connection::session()
            .await
            .context("cannot connect to the D-Bus session bus")?;
        Self::new(&conn).await
    }

    /// GNOME Shell's version (e.g. "50.1").
    pub async fn shell_version(&self) -> Result<String> {
        Ok(self.proxy.shell_version().await?)
    }

    pub async fn helper_status(&self) -> Result<HelperStatus> {
        let info = self
            .proxy
            .get_extension_info(HELPER_UUID)
            .await
            .context("GetExtensionInfo failed (is GNOME Shell running?)")?;
        let user = self.proxy.user_extensions_enabled().await.unwrap_or(true);
        Ok(HelperStatus::from_info(&info, user))
    }

    /// `EnableExtension(HELPER_UUID)`: adds it to the enabled list and
    /// starts it. Returns the new status (still not active if GNOME Shell
    /// does not know it yet or user extensions are switched off).
    pub async fn enable_helper(&self) -> Result<HelperStatus> {
        let ok = self
            .proxy
            .enable_extension(HELPER_UUID)
            .await
            .context("EnableExtension failed")?;
        if !ok {
            log::warn!("GNOME Shell refused to enable {HELPER_UUID}");
        }
        self.helper_status().await
    }

    /// Turns GNOME's global "Extensions" switch on. It affects every user
    /// extension, so only call it when the user asks (e.g. a button).
    pub async fn enable_user_extensions(&self) -> Result<()> {
        Ok(self.proxy.set_user_extensions_enabled(true).await?)
    }

    /// Yields the new status every time the helper's state changes (e.g.
    /// the user toggles it in the Extensions app), to update a warning live.
    pub async fn helper_changes(&self) -> Result<impl Stream<Item = HelperStatus> + use<>> {
        let stream = self
            .proxy
            .receive_extension_state_changed_with_args(&[(0, HELPER_UUID)])
            .await?;
        let proxy = self.proxy.clone();
        Ok(stream.filter_map(move |signal| {
            let proxy = proxy.clone();
            async move {
                let args = signal.args().ok()?;
                let user = proxy.user_extensions_enabled().await.unwrap_or(true);
                Some(HelperStatus::from_info(args.state(), user))
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::Variant;

    fn info(pairs: &[(&str, Variant<'_>)]) -> HashMap<String, OwnedVariant> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), OwnedVariant::try_from(v.clone()).unwrap()))
            .collect()
    }

    #[test]
    fn unknown_extension_needs_relogin() {
        let status = HelperStatus::from_info(&HashMap::new(), true);
        assert_eq!(status.state, None);
        assert!(status.needs_relogin());
        assert!(!status.is_active());
        assert!(!status.can_enable());
    }

    #[test]
    fn active_extension() {
        let status = HelperStatus::from_info(
            &info(&[
                ("state", Variant::from(1.0f64)),
                ("enabled", Variant::from(true)),
                ("error", Variant::from("")),
            ]),
            true,
        );
        assert!(status.is_active());
        assert!(status.enabled);
        assert_eq!(status.error, None);
        assert!(!status.can_enable());
    }

    #[test]
    fn inactive_extension_can_be_enabled() {
        let status = HelperStatus::from_info(&info(&[("state", Variant::from(2.0f64))]), true);
        assert_eq!(status.state, Some(ExtensionState::Inactive));
        // No `enabled` key: derived from the state.
        assert!(!status.enabled);
        assert!(status.can_enable());
    }

    #[test]
    fn error_and_out_of_date() {
        let status = HelperStatus::from_info(
            &info(&[
                ("state", Variant::from(3.0f64)),
                ("error", Variant::from("TypeError: boom")),
            ]),
            true,
        );
        assert_eq!(status.state, Some(ExtensionState::Error));
        assert_eq!(status.error.as_deref(), Some("TypeError: boom"));
        assert!(status.describe().contains("boom"));

        let status = HelperStatus::from_info(&info(&[("state", Variant::from(4.0f64))]), true);
        assert_eq!(status.state, Some(ExtensionState::OutOfDate));
        assert!(!status.can_enable());
    }

    #[test]
    fn switched_off_user_extensions() {
        let status = HelperStatus::from_info(
            &info(&[
                ("state", Variant::from(6.0f64)),
                ("enabled", Variant::from(true)),
            ]),
            false,
        );
        assert!(status.can_enable());
        assert!(status.describe().contains("switched off"));
    }
}
