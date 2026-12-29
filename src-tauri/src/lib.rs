//! Tauri application shell. It wires the frontend to the platform-independent
//! core, the platform crates and storage, and holds no domain logic itself.

mod actions;
mod agents;
mod commands;
mod desktop;
#[cfg(test)]
mod ipc_tests;
mod layouts;
mod licensing;
mod logging;
mod overlays;
mod platform;
mod shortcuts;
mod startup;
mod state;
mod updater;
mod updates;

use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use tauri::{Emitter, Manager, Runtime};
use ulo_core::Settings;
use ulo_core::agent::{AGENTS_CHANGED_EVENT, CONSENT_TIMEOUT, HELPER_ARGUMENT, KEY_VARIABLE};
use ulo_core::engine::{CaptureBackend, EventSink};
use ulo_core::ipc::{LAYOUTS_CHANGED_EVENT, OVERLAYS_CHANGED_EVENT, StorageHealth};
use ulo_core::plan::Feature;
use ulo_core::shortcuts::SHORTCUTS_CHANGED_EVENT;
use ulo_core::update::UPDATES_CHANGED_EVENT;
use ulo_storage::Fact;

use crate::actions::{ActionQueue, Job, Shell};
use crate::agents::{AgentHooks, AgentService};
use crate::layouts::LayoutService;
use crate::licensing::Licensing;
use crate::overlays::{EngineHost, OverlayService};
use crate::shortcuts::{HotkeyRegistrar, ShortcutService};
use crate::startup::AutoLaunch;
use crate::state::AppState;
use crate::updates::{UpdateHooks, UpdateService, UpdateSource};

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

/// Starts the app, or the helper that AI agents start.
pub fn run() -> ExitCode {
    if std::env::args_os().nth(1).as_deref() == Some(OsStr::new(HELPER_ARGUMENT)) {
        return run_agent_helper();
    }
    run_app();
    ExitCode::SUCCESS
}

/// Before anything of the app is set up: the helper has no window, does not
/// touch the database and may run many times next to the app.
fn run_agent_helper() -> ExitCode {
    let context = context::<tauri::Wry>();
    // Where Tauri has the app's data folder.
    let Some(data_dir) = dirs::data_dir() else {
        eprintln!("there is no folder for the data of apps");
        return ExitCode::FAILURE;
    };
    ulo_agent::run_helper(
        data_dir.join(&context.config().identifier),
        std::env::var(KEY_VARIABLE).ok(),
        env!("CARGO_PKG_VERSION"),
    )
}

fn run_app() {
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
        // Only used from Rust: its own commands are not granted to the
        // window (see `capabilities/default.json`).
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(stay_on_own_pages())
        .on_window_event(desktop::on_window_event);
    with_commands(builder)
        .setup(|app| {
            let handle = app.handle().clone();
            // The app works without a log, too.
            if let Ok(directory) = app.path().app_log_dir() {
                logging::start(&directory);
            }
            let table = desktop::HotkeyTable::default();
            app.manage(table.clone());
            let handle_for_restart = handle.clone();
            let services = Services {
                hotkeys: Box::new(desktop::PluginHotkeys::new(handle.clone(), table)),
                auto_launch: Arc::new(desktop::SystemAutoLaunch::new(&handle.package_info().name)),
                shell: Box::new(desktop::DesktopShell(handle.clone())),
                license_verifier: licensing::verifier(),
                updates: Arc::new(updater::PluginUpdates::new(handle.clone())),
                first_update_check: updates::FIRST_CHECK_DELAY,
                layout_settle_time: layouts::settle_time(),
                opener: SystemOpener(Box::new(desktop::open_with_system)),
                restarter: Restarter(Arc::new(move || desktop::restart(&handle_for_restart))),
                attention: Box::new(desktop::Attention::hook(handle.clone())),
                consent_timeout: CONSENT_TIMEOUT,
            };
            let started = install_with(app, None, platform::create_backend, services)?;
            let tray = desktop::create_tray(&handle);
            // The window is created hidden (see tauri.conf.json), so that a
            // start at sign-in with "start minimized" never flashes it.
            // Without a tray icon it is shown all the same: the app must
            // never run with nothing to see or click. A restart that the
            // user asked for ends where they were: in front of the app.
            let hidden = tray
                && !started.was_asked_for
                && startup::starts_hidden(std::env::args_os(), &started.settings);
            if !hidden {
                desktop::show_main_window(&handle, None);
            }
            Ok(())
        })
        .build(context())
        .expect("failed to start Universal Live Overlay")
        .run(desktop::on_run_event);
}

/// Keeps the window on the app's own pages. Nothing in the interface links to
/// anywhere else; a page from elsewhere would have no access to the app, but
/// it could pass itself off as the app.
fn stay_on_own_pages<R: Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri::plugin::Builder::new("own-pages")
        .on_navigation(|webview, url| {
            let dev_url = webview.config().build.dev_url.as_ref();
            let own = is_own_page(url, dev_url.filter(|_| tauri::is_dev()));
            if !own {
                tracing::warn!("the window was kept from leaving the app");
            }
            own
        })
        .build()
}

fn is_own_page(url: &tauri::Url, dev_url: Option<&tauri::Url>) -> bool {
    let bundled = if cfg!(windows) {
        ("http", "tauri.localhost")
    } else {
        ("tauri", "localhost")
    };
    (url.scheme(), url.host_str().unwrap_or_default()) == bundled
        || dev_url.is_some_and(|dev_url| url.origin() == dev_url.origin())
}

/// The parts of the desktop the app needs besides capture. The app passes
/// the real ones and tests pass stand-ins.
struct Services {
    hotkeys: Box<dyn HotkeyRegistrar>,
    auto_launch: Arc<dyn AutoLaunch>,
    shell: Box<dyn Shell>,
    license_verifier: ulo_license::Verifier,
    updates: Arc<dyn UpdateSource>,
    /// How long after the start the app first looks for updates by itself.
    first_update_check: Duration,
    /// See [`layouts::settle_time`].
    layout_settle_time: Duration,
    opener: SystemOpener,
    restarter: Restarter,
    /// See [`AgentHooks::attention`].
    attention: Box<dyn Fn(bool) + Send + Sync>,
    /// See [`AgentHooks::consent_timeout`].
    consent_timeout: Duration,
}

/// Opens a folder or an address with the program the system has for it, and
/// says whether that worked.
struct SystemOpener(Box<dyn Fn(&OsStr) -> bool + Send + Sync>);

/// Closes every overlay and starts the app again. Returns at once.
#[derive(Clone)]
struct Restarter(Arc<dyn Fn() + Send + Sync>);

/// How a start of the app went.
struct Started {
    settings: Settings,
    /// The user made the app start itself again, or install an update.
    was_asked_for: bool,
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
    // Offline unless the test says otherwise.
    updates: updates::testing::FakeUpdates,
) -> Result<Started, Box<dyn std::error::Error>> {
    struct NoShell;
    impl Shell for NoShell {
        fn show_main_window(&self, _path: Option<&str>) {}
        fn key_recorded(&self, _accelerator: &str) {}
        fn exit(&self) {}
        fn restart(&self) {}
        fn stop_agents(&self) {}
    }
    // Also kept as state under their own types, so a test can steer them.
    let hotkeys = shortcuts::testing::FakeHotkeys::default();
    let auto_launch = startup::testing::FakeAutoLaunch::default();
    app.manage(hotkeys.clone());
    app.manage(auto_launch.clone());
    app.manage(updates.clone());
    let outside = ipc_tests::Outside::default();
    app.manage(outside.clone());
    let (opened, restarts) = (outside.clone(), outside);
    let license_verifier = seller.verifier();
    app.manage(seller);
    let services = Services {
        hotkeys: Box::new(hotkeys),
        auto_launch: Arc::new(auto_launch),
        shell: Box::new(NoShell),
        license_verifier,
        updates: Arc::new(updates),
        first_update_check: Duration::ZERO,
        layout_settle_time: Duration::ZERO,
        opener: SystemOpener(Box::new(move |what| opened.open(what))),
        restarter: Restarter(Arc::new(move || restarts.restart())),
        attention: Box::new(|_| {}),
        consent_timeout: ipc_tests::CONSENT_TIMEOUT,
    };
    install_with(app, database, create_backend, services)
}

/// Opens the database, starts the capture engine on the backend that
/// `create_backend` builds, registers the shortcuts, and hands all of it to
/// the commands. `database` replaces the database file in the app data
/// directory, for tests.
fn install_with<R: Runtime, B: CaptureBackend + 'static>(
    app: &tauri::App<R>,
    database: Option<PathBuf>,
    create_backend: impl FnOnce(EventSink) -> B,
    services: Services,
) -> Result<Started, Box<dyn std::error::Error>> {
    let database = match database {
        Some(path) => path,
        None => app.path().app_data_dir()?.join(DATABASE_FILE),
    };
    let data_dir = database.parent().map(PathBuf::from).unwrap_or_default();
    let state = AppState::open(&database)?;
    // Settings that cannot be read must not keep the app from starting.
    let loaded = state.storage().settings().load();
    // A database that was just replaced after damage holds defaults too.
    let health = state.storage_status().health;
    let settings_are_real = loaded.is_ok() && health == StorageHealth::Ok;
    if health == StorageHealth::RecoveredFromCorruption {
        // They have used the app before; only its memory of that is gone.
        finish_introduction(&state);
    }
    let restart_asked = state
        .storage()
        .facts()
        .take(Fact::RestartAsked)
        .is_ok_and(|asked| asked.is_some());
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
        layouts::restore_last_in_background(layouts.clone(), services.layout_settle_time)?;
    }

    let storage_handle = app.handle().clone();
    let events_handle = app.handle().clone();
    let restarter = services.restarter.clone();
    let closing = host.clone();
    let closing_layouts = layouts.clone();
    let hooks = UpdateHooks {
        storage: Box::new(move |work| work(&storage_handle.state::<AppState>().storage())),
        announce: Box::new(move |status| {
            if let Err(error) = events_handle.emit(UPDATES_CHANGED_EVENT, status) {
                tracing::warn!(%error, "could not announce the state of the updates");
            }
        }),
        close: Arc::new(move || {
            if desktop::close_overlays(&closing) {
                closing_layouts.engine_answered();
            }
            // The installer ends the process without a word to the app.
            closing_layouts.last_layout_is_fine();
        }),
        restart: Box::new(move || (restarter.0)()),
    };
    // The app looks by itself only after the user has seen the switch for
    // it, and never on settings that only stand in for the user's.
    let introduced = introduction_done(&app.state::<AppState>());
    let updates = UpdateService::start(
        services.updates,
        hooks,
        settings.check_for_updates,
        settings_are_real && introduced,
        services.first_update_check,
    )?;
    let was_asked_for = restart_asked || updates.follows_an_update();

    let storage_handle = app.handle().clone();
    let events_handle = app.handle().clone();
    let queue_handle = app.handle().clone();
    let agents = AgentService::new(
        host.clone(),
        layouts.clone(),
        licensing,
        data_dir,
        AgentHooks {
            storage: Box::new(move |work| work(&storage_handle.state::<AppState>().storage())),
            announce: Box::new(move |status| {
                if let Err(error) = events_handle.emit(AGENTS_CHANGED_EVENT, status) {
                    tracing::warn!(%error, "could not announce the state of the agents");
                }
            }),
            attention: services.attention,
            hidden: Box::new(move |overlays| {
                if let Some(queue) = queue_handle.try_state::<ActionQueue>() {
                    queue.send(Job::Hidden(overlays.to_vec()));
                }
            }),
            consent_timeout: services.consent_timeout,
        },
    );

    app.manage(updates);
    app.manage(services.opener);
    app.manage(services.restarter);
    app.manage(layouts);
    app.manage(host);
    app.manage(shortcuts);
    app.manage(queue);
    app.manage(services.auto_launch);
    app.manage(agents.clone());
    // Last, so that an agent finds everything in place.
    agents.set_wanted(settings.agent_control);
    Ok(Started {
        settings,
        was_asked_for,
    })
}

/// Whether the user has been through the introduction, or skipped it. When
/// that cannot be read they have: it must not come back at every start.
fn introduction_done(state: &AppState) -> bool {
    let done = state.storage().facts().get(Fact::IntroductionDone);
    done.map_or(true, |done| done.is_some())
}

fn finish_introduction(state: &AppState) {
    if let Err(error) = state.storage().facts().set(Fact::IntroductionDone, "1") {
        tracing::warn!(error = %error.log_safe(), "could not note that the introduction was shown");
    }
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
        commands::layouts_left_closed,
        commands::onboarding_needed,
        commands::onboarding_finish,
        commands::permission_settings_open,
        commands::app_restart,
        commands::logs_open,
        commands::licenses_open,
        commands::update_status,
        commands::update_check,
        commands::update_download,
        commands::update_install,
        commands::agents_status,
        commands::agent_add,
        commands::agent_remove,
        commands::agent_consent_answer,
        commands::agents_resume,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_stays_on_the_pages_of_the_app() {
        let page = |url: &str| tauri::Url::parse(url).expect("url");
        let bundled = if cfg!(windows) {
            "http://tauri.localhost/index.html"
        } else {
            "tauri://localhost/index.html"
        };
        let dev_url = page("http://localhost:1420");
        assert!(is_own_page(&page(bundled), None));
        assert!(is_own_page(
            &page("http://localhost:1420/#/x"),
            Some(&dev_url)
        ));
        // In a released app the development server is a stranger.
        for stranger in [
            "http://localhost:1420/",
            "https://example.com/",
            "http://tauri.localhost.example.com/",
            "file:///C:/index.html",
            "data:text/html,x",
        ] {
            assert!(!is_own_page(&page(stranger), None), "{stranger}");
        }
    }
}
