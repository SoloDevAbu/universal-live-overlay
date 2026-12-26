//! Tauri application shell. It wires the frontend to the platform-independent
//! core, the platform crates and storage, and holds no domain logic itself.

mod commands;
mod platform;
mod state;

use tauri::Manager;

use crate::state::AppState;

/// File name of the settings database inside the app data directory.
const DATABASE_FILE: &str = "app.db";

pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            app.manage(AppState::open(&data_dir.join(DATABASE_FILE))?);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::storage_status,
            commands::storage_acknowledge_recovery,
            commands::settings_get,
            commands::settings_update,
            commands::settings_reset,
        ])
        .run(tauri::generate_context!())
        .expect("failed to start Universal Live Overlay");
}
