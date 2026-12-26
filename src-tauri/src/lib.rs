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
            let storage = ulo_storage::Storage::open(&data_dir.join(DATABASE_FILE))?;
            app.manage(AppState::new(storage));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![commands::app_info])
        .run(tauri::generate_context!())
        .expect("failed to start Universal Live Overlay");
}
