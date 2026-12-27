//! Tauri application shell. It wires the frontend to the platform-independent
//! core, the platform crates and storage, and holds no domain logic itself.

mod commands;
#[cfg(test)]
mod ipc_tests;
mod overlays;
mod platform;
mod state;

use std::path::PathBuf;

use tauri::{Emitter, Manager, Runtime};
use ulo_core::ipc::OVERLAYS_CHANGED_EVENT;

use crate::overlays::EngineHost;
use crate::state::AppState;

/// File name of the settings database inside the app data directory.
const DATABASE_FILE: &str = "app.db";

pub fn run() {
    with_commands(tauri::Builder::default())
        .setup(|app| install(app, None))
        .run(tauri::generate_context!())
        .expect("failed to start Universal Live Overlay");
}

/// Opens the database, starts the capture engine and hands both to the
/// commands. `database` replaces the database file in the app data
/// directory, for tests.
fn install<R: Runtime>(
    app: &tauri::App<R>,
    database: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    let database = match database {
        Some(path) => path,
        None => app.path().app_data_dir()?.join(DATABASE_FILE),
    };
    let state = AppState::open(&database)?;
    // Settings that cannot be read must not keep the app from starting.
    let settings = state.storage().settings().load().unwrap_or_default();

    let handle = app.handle().clone();
    let host = EngineHost::start(
        platform::create_backend,
        &settings,
        Box::new(move |overlays| {
            if let Err(error) = handle.emit(OVERLAYS_CHANGED_EVENT, overlays) {
                tracing::warn!(%error, "could not announce the overlays");
            }
        }),
    )?;
    app.manage(state);
    app.manage(host);
    Ok(())
}

/// Registers every command. Generic over the runtime so tests can call the
/// real commands without a window system.
fn with_commands<R: Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    builder.invoke_handler(tauri::generate_handler![
        commands::app_info,
        commands::storage_status,
        commands::storage_acknowledge_recovery,
        commands::settings_get,
        commands::settings_update,
        commands::settings_reset,
        commands::capture_status,
        commands::capture_request_permission,
        commands::sources_list,
        commands::overlay_list,
        commands::overlay_create,
        commands::overlay_update,
        commands::overlay_close,
    ])
}
