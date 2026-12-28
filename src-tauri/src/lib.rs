//! Tauri application shell. It wires the frontend to the platform-independent
//! core, the platform crates and storage, and holds no domain logic itself.

mod actions;
mod commands;
mod desktop;
#[cfg(test)]
mod ipc_tests;
mod layouts;
mod licensing;
mod overlays;
mod platform;
mod shortcuts;
mod startup;
mod state;

use std::path::PathBuf;

use std::sync::Arc;

use tauri::{Emitter, Manager, Runtime};
use ulo_core::Settings;
use ulo_core::engine::{CaptureBackend, EventSink};
use ulo_core::ipc::{LAYOUTS_CHANGED_EVENT, OVERLAYS_CHANGED_EVENT};
use ulo_core::plan::Feature;
use ulo_core::shortcuts::SHORTCUTS_CHANGED_EVENT;

use crate::actions::{ActionQueue, Job, Shell};
use crate::layouts::LayoutService;
use crate::licensing::Licensing;
use crate::overlays::{EngineHost, OverlayService};
use crate::shortcuts::{HotkeyRegistrar, ShortcutService};
use crate::startup::AutoLaunch;
use crate::state::AppState;

/// File name of the settings database inside the app data directory.
const DATABASE_FILE: &str = "app.db";

/// The app's configuration, embedded at build time.
///
/// This is the only place the macro may appear: on macOS it also embeds
/// `Info.plist` under a fixed symbol name, so a second use (the tests build
/// their own app) does not link.
fn context<R: tauri::Runtime>() -> tauri::Context<R> {
    tauri::generate_context!()
}

pub fn run() {
    let builder = tauri::Builder::default()
        // First, so a second start ends before it sets anything else up. It
        // brings the running app's window to the front instead.
        .plugin(tauri_plugin_single_instance::init(
            |app, _arguments, _cwd| {
                desktop::show_main_window(app, None);
            },
        ))
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if event.state == tauri_plugin_global_shortcut::ShortcutState::Pressed {
                        desktop::on_hotkey(app, shortcut);
                    }
                })
                .build(),
        )
        .on_window_event(desktop::on_window_event);
    with_commands(builder)
        .setup(|app| {
            let handle = app.handle().clone();
            let table = desktop::HotkeyTable::default();
            app.manage(table.clone());
            let services = Services {
                hotkeys: Box::new(desktop::PluginHotkeys::new(handle.clone(), table)),
                auto_launch: Arc::new(desktop::SystemAutoLaunch::new(&handle.package_info().name)),
                shell: Box::new(desktop::DesktopShell(handle.clone())),
                license_verifier: licensing::verifier(),
            };
            let settings = install_with(app, None, platform::create_backend, services)?;
            let tray = desktop::create_tray(&handle);
            // The window is created hidden (see tauri.conf.json), so that a
            // start at sign-in with "start minimized" never flashes it.
            // Without a tray icon it is shown all the same: the app must
            // never run with nothing to see or click.
            if !(tray && startup::starts_hidden(std::env::args_os(), &settings)) {
                desktop::show_main_window(&handle, None);
            }
            Ok(())
        })
        .build(context())
        .expect("failed to start Universal Live Overlay")
        .run(desktop::on_run_event);
}

/// The parts of the desktop the app needs besides capture. The app passes
/// the real ones and tests pass stand-ins.
struct Services {
    hotkeys: Box<dyn HotkeyRegistrar>,
    auto_launch: Arc<dyn AutoLaunch>,
    shell: Box<dyn Shell>,
    license_verifier: ulo_license::Verifier,
}

/// [`install_with`] on stand-ins: a hotkey table and a startup entry in
/// memory, and a window that is never shown.
#[cfg(test)]
fn install<R: Runtime, B: CaptureBackend + 'static>(
    app: &tauri::App<R>,
    database: Option<PathBuf>,
    create_backend: impl FnOnce(EventSink) -> B,
    // A license key signed by it unlocks Pro. Without one the app is free.
    seller: licensing::testing::TestSeller,
) -> Result<(), Box<dyn std::error::Error>> {
    struct NoShell;
    impl Shell for NoShell {
        fn show_main_window(&self, _path: Option<&str>) {}
        fn key_recorded(&self, _accelerator: &str) {}
        fn exit(&self) {}
    }
    // Also kept as state under their own types, so a test can steer them.
    let hotkeys = shortcuts::testing::FakeHotkeys::default();
    let auto_launch = startup::testing::FakeAutoLaunch::default();
    app.manage(hotkeys.clone());
    app.manage(auto_launch.clone());
    let license_verifier = seller.verifier();
    app.manage(seller);
    let services = Services {
        hotkeys: Box::new(hotkeys),
        auto_launch: Arc::new(auto_launch),
        shell: Box::new(NoShell),
        license_verifier,
    };
    install_with(app, database, create_backend, services).map(|_| ())
}

/// Opens the database, starts the capture engine on the backend that
/// `create_backend` builds, registers the shortcuts, and hands all of it to
/// the commands. `database` replaces the database file in the app data
/// directory, for tests. Returns the settings the app started with.
fn install_with<R: Runtime, B: CaptureBackend + 'static>(
    app: &tauri::App<R>,
    database: Option<PathBuf>,
    create_backend: impl FnOnce(EventSink) -> B,
    services: Services,
) -> Result<Settings, Box<dyn std::error::Error>> {
    let database = match database {
        Some(path) => path,
        None => app.path().app_data_dir()?.join(DATABASE_FILE),
    };
    let state = AppState::open(&database)?;
    // Settings that cannot be read must not keep the app from starting.
    let loaded = state.storage().settings().load();
    // A database that was just replaced after damage holds defaults too.
    let settings_are_real =
        loaded.is_ok() && state.storage_status().health == ulo_core::ipc::StorageHealth::Ok;
    let mut settings = loaded.unwrap_or_default();
    // With stand-in settings the startup entry is left as it is: they say
    // "off" for a user who may have it on.
    if settings_are_real {
        let wanted = startup::reconcile(services.auto_launch.as_ref(), settings.launch_at_startup);
        if wanted != settings.launch_at_startup {
            let patch = ulo_core::SettingsPatch {
                launch_at_startup: Some(wanted),
                ..Default::default()
            };
            match state.storage().settings().update(&patch) {
                Ok(saved) => settings = saved,
                Err(error) => {
                    tracing::warn!(error = %error.log_safe(), "could not save the startup setting");
                }
            }
        }
    }

    let handle = app.handle().clone();
    let host: Arc<dyn OverlayService> = EngineHost::start(
        create_backend,
        &settings,
        Box::new(move |overlays| {
            if let Err(error) = handle.emit(OVERLAYS_CHANGED_EVENT, overlays) {
                tracing::warn!(%error, "could not announce the overlays");
            }
            // Shortcuts of overlays that are gone are dropped on the actions
            // thread, not here: this runs under the engine's lock.
            if let Some(queue) = handle.try_state::<ActionQueue>() {
                queue.send(Job::OverlaysChanged);
            }
        }),
    )?;
    app.manage(state);

    let license_storage = app.handle().clone();
    let licensing = Arc::new(Licensing::start(
        services.license_verifier,
        Box::new(move |work| work(&license_storage.state::<AppState>().storage())),
        host.clone(),
    ));
    app.manage(licensing.clone());

    let storage_handle = app.handle().clone();
    let events_handle = app.handle().clone();
    let shortcuts = Arc::new(ShortcutService::start(
        services.hotkeys,
        Box::new(move |work| work(&storage_handle.state::<AppState>().storage())),
        Box::new(move |shortcuts| {
            if let Err(error) = events_handle.emit(SHORTCUTS_CHANGED_EVENT, shortcuts) {
                tracing::warn!(%error, "could not announce the shortcuts");
            }
        }),
    ));
    // Overlay ids start again with every run, so an overlay shortcut left
    // from the last one would attach itself to a stranger.
    shortcuts.retain_overlays(&[]);
    let queue = ActionQueue::start(host.clone(), shortcuts.clone(), services.shell)?;

    let storage_handle = app.handle().clone();
    let events_handle = app.handle().clone();
    let layouts = Arc::new(LayoutService::new(
        host.clone(),
        shortcuts.clone(),
        Box::new(move |work| work(&storage_handle.state::<AppState>().storage())),
        Box::new(move |layouts| {
            if let Err(error) = events_handle.emit(LAYOUTS_CHANGED_EVENT, layouts) {
                tracing::warn!(%error, "could not announce the layouts");
            }
        }),
    ));
    // Switched on with a license that is gone since, it stays switched on and
    // does nothing.
    if settings.restore_last_layout && licensing.require(Feature::LayoutRestore).is_ok() {
        layouts::restore_last_in_background(layouts.clone())?;
    }

    app.manage(layouts);
    app.manage(host);
    app.manage(shortcuts);
    app.manage(queue);
    app.manage(services.auto_launch);
    Ok(settings)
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
        commands::input_request_permission,
        commands::sources_list,
        commands::overlay_list,
        commands::overlay_create,
        commands::overlay_update,
        commands::overlay_close,
        commands::overlay_recovery_candidates,
        commands::overlay_reconnect,
        commands::overlays_bring_on_screen,
        commands::privacy_mode_get,
        commands::privacy_mode_set,
        commands::overlays_emergency_recover,
        commands::license_status,
        commands::license_activate,
        commands::license_remove,
        commands::shortcuts_list,
        commands::shortcut_set,
        commands::shortcut_reset,
        commands::shortcuts_reset_all,
        commands::shortcuts_set_recording,
        commands::layouts_list,
        commands::layout_save,
        commands::layout_update,
        commands::layout_rename,
        commands::layouts_reorder,
        commands::layout_delete,
        commands::layout_details,
        commands::layout_item_remove,
        commands::layout_restore,
    ])
}
