//! Types that cross the boundary between Rust and the React frontend.
//!
//! Every type here derives `TS`, and `cargo test -p ulo-core` writes the
//! matching TypeScript into `src/ipc/bindings/`. CI fails when the committed
//! bindings differ from what the Rust types generate, so the two sides cannot
//! drift apart. Live video frames never use these types or Tauri IPC at all.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::engine::{BackendCapabilities, PermissionState};

/// Operating systems the app can run on. `Other` covers development builds on
/// unsupported systems, where capture is unavailable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum Platform {
    Windows,
    Macos,
    Other,
}

impl Platform {
    pub const fn current() -> Self {
        if cfg!(target_os = "windows") {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::Macos
        } else {
            Self::Other
        }
    }
}

/// Static facts about the running app, shown in Settings and used by the
/// frontend to adapt to the platform.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub version: String,
    pub platform: Platform,
    pub arch: String,
    /// Whether the operating system offers the capture API the app needs.
    pub capture_supported: bool,
    /// Version of the settings database schema currently applied.
    pub schema_version: u32,
}

/// Error returned by every Tauri command. `code` is stable and safe to match
/// on in the frontend; `message` is for people and must never contain window
/// titles or other screen content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, thiserror::Error)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
#[error("{code:?}: {message}")]
pub struct CommandError {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum ErrorCode {
    Internal,
    Storage,
    Unsupported,
    /// The frontend sent a value the command does not accept.
    InvalidInput,
    /// The overlay the command names does not exist (any more).
    NotFound,
    /// The layout the command names, or that overlay in it, does not exist
    /// (any more).
    LayoutNotFound,
    /// Another layout has this name.
    LayoutNameTaken,
    /// The user has not allowed the app to capture the screen.
    PermissionDenied,
    /// The user has not allowed the app to send input to other
    /// applications, which interactive mode needs.
    InputPermissionDenied,
    /// The window or monitor to capture is gone.
    SourceUnavailable,
    /// The system does not allow this window or monitor to be captured.
    SourceRefused,
    /// The key combination belongs to another action of this app.
    ShortcutTaken,
    /// The system refused the key combination, usually because another
    /// program has it.
    ShortcutUnavailable,
    /// The user's version of the app does not include this. The message
    /// says what and is made for the user.
    NeedsPro,
    /// The license key was not accepted. The message says why and is made
    /// for the user.
    LicenseInvalid,
    /// The user has switched the update check off, so the app does not go
    /// online.
    UpdatesOff,
}

/// A permission the user gives in the system's own settings (macOS).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum SystemPermission {
    ScreenRecording,
    /// To send clicks to other applications, for interactive mode.
    Accessibility,
}

/// Result of the `capture_status` command: what the system can do and
/// whether the app is allowed to do it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct CaptureStatus {
    pub capabilities: BackendCapabilities,
    pub permission: PermissionState,
    /// Whether the app may send input to other applications, for
    /// interactive mode. Always granted where the system asks for nothing.
    pub input_permission: PermissionState,
}

/// Name of the event that carries every overlay (`OverlayInfo[]`) to the
/// frontend after any of them was created, changed, lost or closed.
pub const OVERLAYS_CHANGED_EVENT: &str = "overlays:changed";

/// Name of the event that carries every saved layout (`LayoutInfo[]`) to the
/// frontend after any of them was saved, changed, used or deleted.
pub const LAYOUTS_CHANGED_EVENT: &str = "layouts:changed";

/// Name of the event that asks the main window to open a screen. The payload
/// is the screen's path, such as `/capture`.
pub const NAVIGATE_EVENT: &str = "app:navigate";

/// The capture selector's path, for [`NAVIGATE_EVENT`].
pub const CAPTURE_SCREEN_PATH: &str = "/capture";

/// How the settings database came up when the app started. Anything other
/// than `Ok` is shown to the user once, because it means data was set aside
/// or will not be kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum StorageHealth {
    /// The database opened normally.
    Ok,
    /// The database file was damaged. It was renamed and kept next to the new,
    /// empty database, so settings and layouts are back to their defaults.
    /// Reported on every start until `storage_acknowledge_recovery` is called.
    RecoveredFromCorruption,
    /// The database was written by a newer version of the app. It was left
    /// untouched, and changes made in this session are not saved.
    TemporaryNewerDatabase,
    /// The database could not be opened or upgraded. Changes made in this
    /// session are not saved.
    TemporaryUnavailable,
}

/// Result of the `storage_status` command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct StorageStatus {
    pub health: StorageHealth,
    /// Whether changes made now survive a restart.
    pub persistent: bool,
}

impl StorageStatus {
    pub const fn new(health: StorageHealth) -> Self {
        Self {
            health,
            persistent: matches!(
                health,
                StorageHealth::Ok | StorageHealth::RecoveredFromCorruption
            ),
        }
    }
}

impl CommandError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_info_uses_camel_case_keys() {
        let info = AppInfo {
            version: "0.1.0".into(),
            platform: Platform::Windows,
            arch: "x86_64".into(),
            capture_supported: true,
            schema_version: 1,
        };
        let json = serde_json::to_value(&info).expect("serialize");
        assert_eq!(json["captureSupported"], true);
        assert_eq!(json["schemaVersion"], 1);
        assert_eq!(json["platform"], "windows");
    }

    #[test]
    fn only_temporary_storage_is_not_persistent() {
        assert!(StorageStatus::new(StorageHealth::Ok).persistent);
        assert!(StorageStatus::new(StorageHealth::RecoveredFromCorruption).persistent);
        assert!(!StorageStatus::new(StorageHealth::TemporaryNewerDatabase).persistent);
        assert!(!StorageStatus::new(StorageHealth::TemporaryUnavailable).persistent);
    }

    #[test]
    fn command_error_round_trips() {
        let err = CommandError::new(ErrorCode::Storage, "could not open settings");
        let text = serde_json::to_string(&err).expect("serialize");
        assert!(text.contains("\"code\":\"storage\""));
        let back: CommandError = serde_json::from_str(&text).expect("deserialize");
        assert_eq!(back, err);
    }
}
