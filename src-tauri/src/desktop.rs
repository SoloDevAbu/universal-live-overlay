//! The real desktop behind the traits of `shortcuts`, `actions` and
//! `startup`: the global-shortcut and autostart plugins, the tray icon, and
//! what closing the main window does. Tests replace all of it with
//! stand-ins, so nothing here holds a decision; those are in the modules it
//! serves.

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tauri::menu::{MenuBuilder, MenuEvent};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, RunEvent, Runtime, Window, WindowEvent};
use tauri_plugin_autostart::ManagerExt as _;
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt as _, Modifiers, Shortcut};
use ulo_core::Point;
use ulo_core::ipc::NAVIGATE_EVENT;
use ulo_core::shortcuts::{Accelerator, Key, NamedKey, SHORTCUT_RECORDED_EVENT, ShortcutAction};

use crate::actions::{ActionQueue, Job, Shell};
use crate::shortcuts::{HotkeyRefused, HotkeyRegistrar};
use crate::startup::{AutoLaunch, AutoLaunchFailed};
use crate::state::AppState;

/// Label of the main window in `tauri.conf.json`.
const MAIN_WINDOW: &str = "main";

/// How long "Quit" waits for the overlays to close before the process ends
/// anyway. An engine call gives up on the main thread after five seconds.
const QUIT_GRACE: Duration = Duration::from_secs(8);

/// The name the keyboard-types crate has for a key, which is the name of
/// its physical position (`KeyboardEvent.code`).
fn code_name(key: Key) -> String {
    match key {
        Key::Letter(letter) => format!("Key{letter}"),
        Key::Digit(digit) => format!("Digit{digit}"),
        Key::Function(number) => format!("F{number}"),
        Key::Named(named) => match named {
            NamedKey::Space => "Space",
            NamedKey::Enter => "Enter",
            NamedKey::Backspace => "Backspace",
            NamedKey::Delete => "Delete",
            NamedKey::Insert => "Insert",
            NamedKey::Home => "Home",
            NamedKey::End => "End",
            NamedKey::PageUp => "PageUp",
            NamedKey::PageDown => "PageDown",
            NamedKey::Up => "ArrowUp",
            NamedKey::Down => "ArrowDown",
            NamedKey::Left => "ArrowLeft",
            NamedKey::Right => "ArrowRight",
            NamedKey::Minus => "Minus",
            NamedKey::Equal => "Equal",
            NamedKey::BracketLeft => "BracketLeft",
            NamedKey::BracketRight => "BracketRight",
            NamedKey::Backslash => "Backslash",
            NamedKey::Semicolon => "Semicolon",
            NamedKey::Quote => "Quote",
            NamedKey::Comma => "Comma",
            NamedKey::Period => "Period",
            NamedKey::Slash => "Slash",
            NamedKey::Backquote => "Backquote",
        }
        .to_owned(),
    }
}

/// The plugin's form of a combination.
fn plugin_shortcut(accelerator: Accelerator) -> Option<Shortcut> {
    let code = Code::from_str(&code_name(accelerator.key)).ok()?;
    let mut modifiers = Modifiers::empty();
    for (held, modifier) in [
        (accelerator.ctrl, Modifiers::CONTROL),
        (accelerator.alt, Modifiers::ALT),
        (accelerator.shift, Modifiers::SHIFT),
        (accelerator.meta, Modifiers::SUPER),
    ] {
        if held {
            modifiers |= modifier;
        }
    }
    Some(Shortcut::new(Some(modifiers), code))
}

/// Which combination a hotkey event belongs to, by the plugin's hotkey id.
/// The shortcut handler reads it on the main thread, so its lock is never
/// held across anything that waits.
#[derive(Debug, Clone, Default)]
pub struct HotkeyTable(Arc<Mutex<HashMap<u32, Accelerator>>>);

impl HotkeyTable {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u32, Accelerator>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Registers combinations through the global-shortcut plugin.
pub struct PluginHotkeys<R: Runtime> {
    app: AppHandle<R>,
    table: HotkeyTable,
}

impl<R: Runtime> PluginHotkeys<R> {
    pub fn new(app: AppHandle<R>, table: HotkeyTable) -> Self {
        Self { app, table }
    }
}

impl<R: Runtime> HotkeyRegistrar for PluginHotkeys<R> {
    fn register(&self, accelerator: Accelerator) -> Result<(), HotkeyRefused> {
        let shortcut = plugin_shortcut(accelerator).ok_or(HotkeyRefused)?;
        // The table first: the key may be pressed the moment the system has it.
        self.table.lock().insert(shortcut.id(), accelerator);
        self.app.global_shortcut().register(shortcut).map_err(|_| {
            self.table.lock().remove(&shortcut.id());
            HotkeyRefused
        })
    }

    fn unregister(&self, accelerator: Accelerator) {
        let Some(shortcut) = plugin_shortcut(accelerator) else {
            return;
        };
        if self.app.global_shortcut().unregister(shortcut).is_err() {
            tracing::warn!("the system did not release a shortcut");
        }
        self.table.lock().remove(&shortcut.id());
    }
}

/// Called by the plugin on the main thread for every registered
/// combination that is pressed. Only queues the work.
pub fn on_hotkey<R: Runtime>(app: &AppHandle<R>, shortcut: &Shortcut) {
    let Some(table) = app.try_state::<HotkeyTable>() else {
        return;
    };
    let Some(accelerator) = table.lock().get(&shortcut.id()).copied() else {
        return;
    };
    send(
        app,
        Job::Pressed {
            accelerator,
            pointer: pointer(app),
        },
    );
}

/// Where the pointer is, in desktop pixels.
fn pointer<R: Runtime>(app: &AppHandle<R>) -> Option<Point> {
    let position = app.cursor_position().ok()?;
    Some(Point {
        x: position.x.floor() as i32,
        y: position.y.floor() as i32,
    })
}

fn send<R: Runtime>(app: &AppHandle<R>, job: Job) {
    if let Some(queue) = app.try_state::<ActionQueue>() {
        queue.send(job);
    }
}

/// The system's startup entry, through the autostart plugin.
pub struct PluginAutoLaunch<R: Runtime>(pub AppHandle<R>);

impl<R: Runtime> AutoLaunch for PluginAutoLaunch<R> {
    fn is_enabled(&self) -> Result<bool, AutoLaunchFailed> {
        // The plugin's error text names the app's path; it is not logged.
        self.0
            .autolaunch()
            .is_enabled()
            .map_err(|_| AutoLaunchFailed)
    }

    fn set(&self, enabled: bool) -> Result<(), AutoLaunchFailed> {
        let entry = self.0.autolaunch();
        let changed = if enabled {
            entry.enable()
        } else {
            entry.disable()
        };
        changed.map_err(|_| AutoLaunchFailed)
    }
}

/// The window and event loop, for the actions thread.
pub struct DesktopShell<R: Runtime>(pub AppHandle<R>);

impl<R: Runtime> Shell for DesktopShell<R> {
    fn show_main_window(&self, path: Option<&str>) {
        show_main_window(&self.0, path);
    }

    fn key_recorded(&self, accelerator: &str) {
        if let Err(error) = self.0.emit(SHORTCUT_RECORDED_EVENT, accelerator) {
            tracing::warn!(%error, "could not pass a key press to the shortcut editor");
        }
    }

    fn exit(&self) {
        self.0.exit(0);
    }
}

/// Brings the main window to the front, on the screen at `path` if given.
/// Safe on any thread.
pub fn show_main_window<R: Runtime>(app: &AppHandle<R>, path: Option<&str>) {
    let Some(window) = app.get_webview_window(MAIN_WINDOW) else {
        return;
    };
    // Each step is tried even when one before it failed.
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
    if let Some(path) = path
        && let Err(error) = app.emit(NAVIGATE_EVENT, path)
    {
        tracing::warn!(%error, "could not open a screen of the main window");
    }
}

/// Whether the tray icon exists. Without it a hidden main window could not
/// be brought back, so closing the window then quits.
#[derive(Debug, Default)]
pub struct TrayPresent(AtomicBool);

mod menu_id {
    pub const OPEN: &str = "open";
    pub const NEW_CAPTURE: &str = "new-capture";
    pub const TOGGLE_ALL: &str = "toggle-all";
    pub const EMERGENCY: &str = "emergency";
    pub const QUIT: &str = "quit";
}

/// Adds the tray icon with its menu. The app runs without it when the
/// system has no tray.
pub fn create_tray<R: Runtime>(app: &AppHandle<R>) {
    let present = match build_tray(app) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, "no tray icon; closing the main window will quit");
            false
        }
    };
    app.manage(TrayPresent(AtomicBool::new(present)));
}

fn build_tray<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let menu = MenuBuilder::new(app)
        .text(menu_id::OPEN, "Open Universal Live Overlay")
        .text(menu_id::NEW_CAPTURE, "New capture")
        .separator()
        .text(menu_id::TOGGLE_ALL, "Hide or show all overlays")
        .text(
            menu_id::EMERGENCY,
            "Emergency recovery: hide all, click-through off",
        )
        .separator()
        .text(menu_id::QUIT, "Quit")
        .build()?;
    let mut tray = TrayIconBuilder::with_id("main")
        .tooltip("Universal Live Overlay")
        .menu(&menu)
        // Windows: a left click opens the app and a right click the menu.
        // macOS: any click opens the menu, as its menu bar items do.
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .on_menu_event(on_menu_event)
        .on_tray_icon_event(|tray, event| {
            if !cfg!(target_os = "macos")
                && let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
            {
                send(tray.app_handle(), Job::ShowMainWindow);
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}

/// Runs on the main thread, so it only queues the work.
fn on_menu_event<R: Runtime>(app: &AppHandle<R>, event: MenuEvent) {
    let run = |action| Job::Run {
        action,
        pointer: None,
    };
    match event.id().as_ref() {
        menu_id::OPEN => send(app, Job::ShowMainWindow),
        menu_id::NEW_CAPTURE => send(app, run(ShortcutAction::NewCapture)),
        menu_id::TOGGLE_ALL => send(app, run(ShortcutAction::ToggleAll)),
        menu_id::EMERGENCY => send(app, run(ShortcutAction::Emergency)),
        menu_id::QUIT => quit(app),
        _ => {}
    }
}

/// Closes the overlays on the actions thread and then ends the process.
/// "Quit" must always quit, so the process also ends when that takes too
/// long, for example because the capture engine hangs.
pub fn quit<R: Runtime>(app: &AppHandle<R>) {
    send(app, Job::Quit);
    let spawned = std::thread::Builder::new()
        .name("ulo-quit-watchdog".into())
        .spawn(|| {
            std::thread::sleep(QUIT_GRACE);
            tracing::warn!("quitting took too long; ending the process");
            std::process::exit(0);
        });
    if spawned.is_err() {
        std::process::exit(0);
    }
}

/// Closing the main window hides it and leaves the overlays running when
/// the "close to tray" setting is on; otherwise it quits the app.
pub fn on_window_event<R: Runtime>(window: &Window<R>, event: &WindowEvent) {
    let WindowEvent::CloseRequested { api, .. } = event else {
        return;
    };
    if window.label() != MAIN_WINDOW {
        return;
    }
    let app = window.app_handle();
    // The window is kept in both cases: the overlays have to be closed
    // before the process ends, which `quit` does.
    api.prevent_close();
    let _ = window.hide();
    if !stays_in_tray(app) {
        quit(app);
    }
}

fn stays_in_tray<R: Runtime>(app: &AppHandle<R>) -> bool {
    let tray = app
        .try_state::<TrayPresent>()
        .is_some_and(|present| present.0.load(Ordering::Relaxed));
    // Settings that cannot be read count as their default, which is on.
    tray && app.try_state::<AppState>().is_none_or(|state| {
        state
            .storage()
            .settings()
            .load()
            .map(|settings| settings.close_to_tray)
            .unwrap_or(true)
    })
}

pub fn on_run_event<R: Runtime>(app: &AppHandle<R>, event: RunEvent) {
    match event {
        // The user asked the app to end (not our own `exit`, which has a
        // code): close the overlays first.
        RunEvent::ExitRequested {
            code: None, api, ..
        } if app.try_state::<ActionQueue>().is_some() => {
            api.prevent_exit();
            quit(app);
        }
        // A click on the Dock icon while the window is hidden in the tray.
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => show_main_window(app, None),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use ulo_core::shortcuts::ShortcutMap;

    use super::*;

    #[test]
    fn every_key_an_accelerator_can_name_has_a_key_code() {
        let mut keys: Vec<Key> = Vec::new();
        keys.extend(('A'..='Z').map(Key::Letter));
        keys.extend((0..=9).map(Key::Digit));
        keys.extend((1..=24).map(Key::Function));
        keys.extend(NamedKey::ALL.iter().copied().map(Key::Named));
        for key in keys {
            assert!(
                Code::from_str(&code_name(key)).is_ok(),
                "{key} has no key code"
            );
        }
    }

    #[test]
    fn combinations_keep_their_modifiers_and_get_distinct_ids() {
        let shortcut = |text: &str| plugin_shortcut(text.parse().expect("accelerator"));
        assert_eq!(
            shortcut("Ctrl+Alt+Shift+Backspace"),
            Some(Shortcut::new(
                Some(Modifiers::CONTROL | Modifiers::ALT | Modifiers::SHIFT),
                Code::Backspace
            ))
        );
        assert_eq!(
            shortcut("Meta+Up"),
            Some(Shortcut::new(Some(Modifiers::SUPER), Code::ArrowUp))
        );
        assert_eq!(
            shortcut("F5"),
            Some(Shortcut::new(Some(Modifiers::empty()), Code::F5))
        );

        let mut ids: Vec<u32> = ShortcutMap::with_defaults()
            .accelerators()
            .chain(
                ["Ctrl+H", "Alt+H", "Shift+F1", "F1", "Meta+H"]
                    .map(|text| text.parse().expect("accelerator")),
            )
            .map(|accelerator| plugin_shortcut(accelerator).expect("shortcut").id())
            .collect();
        let count = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), count);
    }
}
