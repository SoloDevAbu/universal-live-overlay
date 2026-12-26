//! Types that cross the boundary between Rust and the React frontend.
//!
//! Every type here derives `TS`, and `cargo test -p ulo-core` writes the
//! matching TypeScript into `src/ipc/bindings/`. CI fails when the committed
//! bindings differ from what the Rust types generate, so the two sides cannot
//! drift apart. Live video frames never use these types or Tauri IPC at all.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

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
    fn command_error_round_trips() {
        let err = CommandError::new(ErrorCode::Storage, "could not open settings");
        let text = serde_json::to_string(&err).expect("serialize");
        assert!(text.contains("\"code\":\"storage\""));
        let back: CommandError = serde_json::from_str(&text).expect("deserialize");
        assert_eq!(back, err);
    }
}
