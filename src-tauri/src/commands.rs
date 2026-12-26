//! Tauri commands. Each one is a thin adapter: argument and result types live
//! in `ulo_core`, and the matching TypeScript wrapper is in
//! `src/ipc/commands.ts`.

use tauri::State;
use ulo_core::ipc::{AppInfo, CommandError, ErrorCode, Platform, StorageStatus};
use ulo_core::{Settings, SettingsPatch};
use ulo_storage::{Storage, StorageError};

use crate::platform;
use crate::state::AppState;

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

#[tauri::command]
pub fn app_info(state: State<'_, AppState>) -> CommandResult<AppInfo> {
    build_app_info(&state.storage(), platform::is_capture_supported())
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
#[tauri::command]
pub fn settings_update(
    state: State<'_, AppState>,
    patch: SettingsPatch,
) -> CommandResult<Settings> {
    state
        .storage()
        .settings()
        .update(&patch)
        .map_err(storage_error)
}

/// Puts every setting back to its default and returns the defaults.
#[tauri::command]
pub fn settings_reset(state: State<'_, AppState>) -> CommandResult<Settings> {
    state.storage().settings().reset().map_err(storage_error)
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
