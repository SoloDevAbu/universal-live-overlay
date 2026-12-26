//! Tauri commands. Each one is a thin adapter: argument and result types live
//! in `ulo_core::ipc`, and the matching TypeScript wrapper is in
//! `src/ipc/commands.ts`.

use tauri::State;
use ulo_core::ipc::{AppInfo, CommandError, ErrorCode, Platform};
use ulo_storage::Storage;

use crate::platform;
use crate::state::AppState;

type CommandResult<T> = Result<T, CommandError>;

fn build_app_info(storage: &Storage, capture_supported: bool) -> CommandResult<AppInfo> {
    let schema_version = storage.schema_version().map_err(|err| {
        tracing::error!(error = %err, "could not read the schema version");
        CommandError::new(ErrorCode::Storage, "Could not read the settings database.")
    })?;
    Ok(AppInfo {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        platform: Platform::current(),
        arch: std::env::consts::ARCH.to_owned(),
        capture_supported,
        schema_version,
    })
}

#[tauri::command]
pub fn app_info(state: State<'_, AppState>) -> CommandResult<AppInfo> {
    build_app_info(&state.storage(), platform::is_capture_supported())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_info_reports_version_and_schema() {
        let storage = Storage::open_in_memory().expect("open storage");
        let info = build_app_info(&storage, true).expect("app info");
        assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(info.schema_version, 1);
        assert_eq!(info.platform, Platform::current());
        assert!(info.capture_supported);
    }
}
