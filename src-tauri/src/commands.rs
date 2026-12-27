//! Tauri commands. Each one is a thin adapter: argument and result types live
//! in `ulo_core`, and the matching TypeScript wrapper is in
//! `src/ipc/commands.ts`.

use std::sync::Arc;

use tauri::State;
use ulo_core::engine::{
    CreateOverlay, OverlayId, OverlayInfo, OverlayPatch, PermissionState, SourceList,
};
use ulo_core::ipc::{AppInfo, CaptureStatus, CommandError, ErrorCode, Platform, StorageStatus};
use ulo_core::{Settings, SettingsPatch};
use ulo_storage::{Storage, StorageError};

use crate::overlays::OverlayService;
use crate::state::AppState;

/// The engine as commands receive it.
type Host<'a> = State<'a, Arc<dyn OverlayService>>;

type CommandResult<T> = Result<T, CommandError>;

/// Turns a storage failure into what the frontend may see. A rejected
/// setting names the field and its range, which is safe to show. Everything
/// else is logged here and reported with a fixed message.
fn storage_error(err: StorageError) -> CommandError {
    match err {
        StorageError::InvalidSettings(reason) => {
            CommandError::new(ErrorCode::InvalidInput, reason.to_string())
        }
        other => {
            // The error's own text can hold the database path or stored values.
            tracing::error!(error = %other.log_safe(), "settings database error");
            CommandError::new(
                ErrorCode::Storage,
                "Could not access the settings database.",
            )
        }
    }
}

fn build_app_info(storage: &Storage, capture_supported: bool) -> CommandResult<AppInfo> {
    Ok(AppInfo {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        platform: Platform::current(),
        arch: std::env::consts::ARCH.to_owned(),
        capture_supported,
        schema_version: storage.schema_version().map_err(storage_error)?,
    })
}

/// Asks the engine first and the database second, never one while holding
/// the other: see `AppState::settings_order`.
#[tauri::command(async)]
pub fn app_info(state: State<'_, AppState>, host: Host<'_>) -> CommandResult<AppInfo> {
    let capture_supported = host.status().capabilities.capture_supported;
    build_app_info(&state.storage(), capture_supported)
}

/// How the settings database came up at startup. The frontend asks once and
/// tells the user when data was set aside or will not be saved.
#[tauri::command]
pub fn storage_status(state: State<'_, AppState>) -> StorageStatus {
    state.storage_status()
}

/// Call after the user has been shown that their damaged database was
/// replaced. Later starts then report a normal database again.
#[tauri::command]
pub fn storage_acknowledge_recovery(state: State<'_, AppState>) -> CommandResult<StorageStatus> {
    state.acknowledge_storage_recovery().map_err(storage_error)
}

#[tauri::command]
pub fn settings_get(state: State<'_, AppState>) -> CommandResult<Settings> {
    state.storage().settings().load().map_err(storage_error)
}

/// Changes the settings named in `patch` and returns all settings.
#[tauri::command(async)]
pub fn settings_update(
    state: State<'_, AppState>,
    host: Host<'_>,
    patch: SettingsPatch,
) -> CommandResult<Settings> {
    let _in_order = state.settings_order();
    let settings = state
        .storage()
        .settings()
        .update(&patch)
        .map_err(storage_error)?;
    host.apply_settings(&settings);
    Ok(settings)
}

/// Puts every setting back to its default and returns the defaults.
#[tauri::command(async)]
pub fn settings_reset(state: State<'_, AppState>, host: Host<'_>) -> CommandResult<Settings> {
    let _in_order = state.settings_order();
    let settings = state.storage().settings().reset().map_err(storage_error)?;
    host.apply_settings(&settings);
    Ok(settings)
}

// Everything below reaches the capture engine. These commands are `async` so
// that Tauri runs them on a worker thread: a backend may wait for the main
// thread, which must therefore never be the one calling it.

/// What the system can capture and whether the app is allowed to.
#[tauri::command(async)]
pub fn capture_status(host: Host<'_>) -> CaptureStatus {
    host.status()
}

/// Asks the user for the permission to capture the screen. Only call this
/// when the user pressed a button for it.
#[tauri::command(async)]
pub fn capture_request_permission(host: Host<'_>) -> PermissionState {
    host.request_permission()
}

/// The monitors and windows that can be captured right now.
#[tauri::command(async)]
pub fn sources_list(host: Host<'_>) -> CommandResult<SourceList> {
    host.sources()
}

#[tauri::command(async)]
pub fn overlay_list(host: Host<'_>) -> Vec<OverlayInfo> {
    host.overlays()
}

/// Creates an overlay. Everything the request leaves out comes from the settings.
#[tauri::command(async)]
pub fn overlay_create(host: Host<'_>, request: CreateOverlay) -> CommandResult<OverlayInfo> {
    host.create(&request)
}

/// Changes the fields named in `patch`. All of them take effect or none.
#[tauri::command(async)]
pub fn overlay_update(
    host: Host<'_>,
    id: OverlayId,
    patch: OverlayPatch,
) -> CommandResult<OverlayInfo> {
    host.update(id, &patch)
}

#[tauri::command(async)]
pub fn overlay_close(host: Host<'_>, id: OverlayId) -> CommandResult<()> {
    host.close(id)
}

/// Moves every overlay that is on no monitor any more back onto one, for
/// after a monitor was disconnected. Returns whether any had to be moved.
#[tauri::command(async)]
pub fn overlays_bring_on_screen(host: Host<'_>) -> CommandResult<bool> {
    host.bring_on_screen()
}

/// Whether privacy mode is on. While it is, overlays marked sensitive are
/// hidden; they come back when it is switched off.
#[tauri::command(async)]
pub fn privacy_mode_get(host: Host<'_>) -> bool {
    host.privacy_mode()
}

/// Switches privacy mode and returns what it is then. It is not saved: the
/// app starts with it off.
#[tauri::command(async)]
pub fn privacy_mode_set(host: Host<'_>, on: bool) -> bool {
    host.set_privacy_mode(on)
}

#[cfg(test)]
mod tests {
    use ulo_core::SettingsError;

    use super::*;

    #[test]
    fn app_info_reports_version_and_schema() {
        let storage = Storage::open_in_memory().expect("open storage");
        let info = build_app_info(&storage, true).expect("app info");
        assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(info.schema_version, ulo_storage::LATEST_SCHEMA_VERSION);
        assert_eq!(info.platform, Platform::current());
        assert!(info.capture_supported);
    }

    #[test]
    fn a_rejected_setting_is_reported_as_invalid_input_with_its_field() {
        let storage = Storage::open_in_memory().expect("open storage");
        let patch = SettingsPatch {
            snap_distance_px: Some(0),
            ..Default::default()
        };
        let err = storage
            .settings()
            .update(&patch)
            .map_err(storage_error)
            .expect_err("out of range");
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert_eq!(err.message, "snapDistancePx must be between 1 and 64");
    }

    #[test]
    fn other_storage_failures_get_a_fixed_message() {
        // The detail of a database error can quote stored values, so it must
        // not reach the frontend.
        let err = storage_error(StorageError::AcceleratorTaken {
            action: "secret detail".into(),
        });
        assert_eq!(err.code, ErrorCode::Storage);
        assert_eq!(err.message, "Could not access the settings database.");

        let err = storage_error(StorageError::InvalidSettings(SettingsError::OutOfRange {
            field: "x",
            min: 1,
            max: 2,
        }));
        assert_eq!(err.code, ErrorCode::InvalidInput);
    }
}
