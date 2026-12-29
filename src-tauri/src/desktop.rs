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
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt as _, Modifiers, Shortcut};
use ulo_core::ipc::NAVIGATE_EVENT;
use ulo_core::shortcuts::{Accelerator, Key, NamedKey, SHORTCUT_RECORDED_EVENT, ShortcutAction};

use crate::actions::{ActionQueue, Job, Shell};
use crate::agents::AgentService;
use crate::layouts::LayoutService;
use crate::overlays::OverlayService;
use crate::platform::{self, Leave, Place};
use crate::shortcuts::{HotkeyRefused, HotkeyRegistrar};
use crate::startup::{AUTOSTART_ARGUMENT, AutoLaunch, AutoLaunchFailed};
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

/// Where a key sits on the keyboard, as its scan code, for the keys whose
/// meaning depends on the keyboard layout: letters, digits and punctuation.
/// `None` for keys that are the same in every layout.
fn scan_code(key: Key) -> Option<u32> {
    const LETTERS: [(char, u32); 26] = [
        ('Q', 0x10),
        ('W', 0x11),
        ('E', 0x12),
        ('R', 0x13),
        ('T', 0x14),
        ('Y', 0x15),
        ('U', 0x16),
        ('I', 0x17),
        ('O', 0x18),
        ('P', 0x19),
        ('A', 0x1E),
        ('S', 0x1F),
        ('D', 0x20),
        ('F', 0x21),
        ('G', 0x22),
        ('H', 0x23),
        ('J', 0x24),
        ('K', 0x25),
        ('L', 0x26),
        ('Z', 0x2C),
        ('X', 0x2D),
        ('C', 0x2E),
        ('V', 0x2F),
        ('B', 0x30),
        ('N', 0x31),
        ('M', 0x32),
    ];
    match key {
        Key::Letter(letter) => LETTERS
            .iter()
            .find(|(name, _)| *name == letter)
            .map(|(_, scan)| *scan),
        // The row is 1 to 9, then 0.
        Key::Digit(0) => Some(0x0B),
        Key::Digit(digit) => Some(0x01 + u32::from(digit)),
        Key::Function(_) => None,
        Key::Named(named) => match named {
            NamedKey::Minus => Some(0x0C),
            NamedKey::Equal => Some(0x0D),
            NamedKey::BracketLeft => Some(0x1A),
            NamedKey::BracketRight => Some(0x1B),
            NamedKey::Semicolon => Some(0x27),
            NamedKey::Quote => Some(0x28),
            NamedKey::Backquote => Some(0x29),
            NamedKey::Backslash => Some(0x2B),
            NamedKey::Comma => Some(0x33),
            NamedKey::Period => Some(0x34),
            NamedKey::Slash => Some(0x35),
            _ => None,
        },
    }
}

/// The key code the hotkey library registers as the Windows virtual key
/// `virtual_key`. The reverse of its own table.
fn code_for_virtual_key(virtual_key: u32) -> Option<Code> {
    let name = match virtual_key {
        0x30..=0x39 => format!("Digit{}", virtual_key - 0x30),
        0x41..=0x5A => format!("Key{}", char::from_u32(virtual_key)?),
        0xBA => "Semicolon".to_owned(),
        0xBB => "Equal".to_owned(),
        0xBC => "Comma".to_owned(),
        0xBD => "Minus".to_owned(),
        0xBE => "Period".to_owned(),
        0xBF => "Slash".to_owned(),
        0xC0 => "Backquote".to_owned(),
        0xDB => "BracketLeft".to_owned(),
        0xDC => "Backslash".to_owned(),
        0xDD => "BracketRight".to_owned(),
        0xDE => "Quote".to_owned(),
        _ => return None,
    };
    Code::from_str(&name).ok()
}

/// The key code to register for `key`, so that the hotkey is the physical
/// key the accelerator names.
///
/// macOS registers by physical key, so the name is the code. Windows
/// registers by virtual key, which the keyboard layout assigns: there the
/// physical key is looked up in the layout (`layout` gives the virtual key
/// for a scan code) and the code that stands for that virtual key is used.
/// `None` when the layout has no usable key at that position.
fn key_code(key: Key, layout: impl Fn(u32) -> Option<u32>) -> Option<Code> {
    let physical = Code::from_str(&code_name(key)).ok()?;
    let Some(scan_code) = scan_code(key) else {
        return Some(physical);
    };
    match layout(scan_code) {
        None => Some(physical),
        Some(virtual_key) => code_for_virtual_key(virtual_key),
    }
}

/// The plugin's form of a combination.
fn plugin_shortcut(accelerator: Accelerator) -> Option<Shortcut> {
    plugin_shortcut_in(accelerator, crate::platform::layout_virtual_key)
}

fn plugin_shortcut_in(
    accelerator: Accelerator,
    layout: impl Fn(u32) -> Option<u32>,
) -> Option<Shortcut> {
    let code = key_code(accelerator.key, layout)?;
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

/// What was registered for each combination. It is looked up again to
/// release it, because the keyboard layout, and with it the answer of
/// `plugin_shortcut`, may have changed since.
type Registered = Mutex<HashMap<Accelerator, Shortcut>>;

impl HotkeyTable {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u32, Accelerator>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Registers combinations through the global-shortcut plugin.
pub struct PluginHotkeys<R: Runtime> {
    app: AppHandle<R>,
    table: HotkeyTable,
    registered: Registered,
}

impl<R: Runtime> PluginHotkeys<R> {
    pub fn new(app: AppHandle<R>, table: HotkeyTable) -> Self {
        Self {
            app,
            table,
            registered: Mutex::default(),
        }
    }
}

impl<R: Runtime> HotkeyRegistrar for PluginHotkeys<R> {
    fn register(&self, accelerator: Accelerator) -> Result<(), HotkeyRefused> {
        let shortcut = plugin_shortcut(accelerator).ok_or(HotkeyRefused)?;
        {
            // Two physical keys cannot share a virtual key, but a layout
            // could map two of ours to one code; the first keeps it.
            let mut table = self.table.lock();
            if table.contains_key(&shortcut.id()) {
                return Err(HotkeyRefused);
            }
            // The table first: the key may be pressed the moment the system has it.
            table.insert(shortcut.id(), accelerator);
        }
        if self.app.global_shortcut().register(shortcut).is_err() {
            self.table.lock().remove(&shortcut.id());
            return Err(HotkeyRefused);
        }
        self.registered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(accelerator, shortcut);
        Ok(())
    }

    fn unregister(&self, accelerator: Accelerator) {
        let shortcut = self
            .registered
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&accelerator);
        let Some(shortcut) = shortcut else {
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
            pointer: crate::platform::pointer(app),
        },
    );
}

fn send<R: Runtime>(app: &AppHandle<R>, job: Job) {
    if let Some(queue) = app.try_state::<ActionQueue>() {
        queue.send(job);
    }
}

/// The system's startup entry: a value under the current user's `Run` key
/// on Windows, a launch agent on macOS.
pub struct SystemAutoLaunch(Option<auto_launch::AutoLaunch>);

impl SystemAutoLaunch {
    /// `name` is what the entry is called in the system's list.
    pub fn new(name: &str) -> Self {
        let entry = std::env::current_exe().ok().and_then(|path| {
            auto_launch::AutoLaunchBuilder::new()
                .set_app_name(name)
                .set_app_path(&path.display().to_string())
                .set_args(&[AUTOSTART_ARGUMENT])
                // Never the machine-wide key: an app that once ran as
                // administrator would write there, and could not remove the
                // entry again in a normal run.
                .set_windows_enable_mode(auto_launch::WindowsEnableMode::CurrentUser)
                .set_macos_launch_mode(auto_launch::MacOSLaunchMode::LaunchAgent)
                .build()
                .ok()
        });
        Self(entry)
    }

    fn entry(&self) -> Result<&auto_launch::AutoLaunch, AutoLaunchFailed> {
        self.0.as_ref().ok_or(AutoLaunchFailed)
    }
}

impl AutoLaunch for SystemAutoLaunch {
    fn is_enabled(&self) -> Result<bool, AutoLaunchFailed> {
        // The library's error text names the app's path; it is not logged.
        self.entry()?.is_enabled().map_err(|_| AutoLaunchFailed)
    }

    fn set(&self, enabled: bool) -> Result<(), AutoLaunchFailed> {
        let entry = self.entry()?;
        if enabled {
            return entry.enable().map_err(|_| AutoLaunchFailed);
        }
        match entry.disable() {
            Ok(()) => {}
            // Removing what is not there is not a failure.
            Err(auto_launch::Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(AutoLaunchFailed),
        }
        // Believed only when the system agrees: an entry this run may not
        // remove (written by an older version for all users) must not be
        // reported as gone.
        match entry.is_enabled() {
            Ok(false) => Ok(()),
            _ => Err(AutoLaunchFailed),
        }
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
        engine_answered(&self.0);
        self.0.exit(0);
    }

    fn restart(&self) {
        engine_answered(&self.0);
        // The new process starts after this one has let go of everything,
        // so it is not taken for a second start of a running app.
        self.0.request_restart();
    }

    fn stop_agents(&self) {
        if let Some(agents) = self.0.try_state::<Arc<AgentService>>() {
            agents.pause();
        }
    }
}

/// Shows the main window over everything else while an agent waits for the
/// user's answer, and puts it back where it was afterwards.
#[derive(Debug, Default)]
pub struct Attention {
    /// What was done to the window for the question that is open.
    changed: Mutex<Option<(Leave, Place)>>,
}

impl Attention {
    /// For [`crate::agents::AgentHooks::attention`]. Not for the main thread.
    pub fn hook<R: Runtime>(app: AppHandle<R>) -> impl Fn(bool) + Send + Sync {
        app.manage(Self::default());
        move |wanted| {
            if let Some(window) = app.get_webview_window(MAIN_WINDOW) {
                app.state::<Self>().set(&window, wanted);
            }
        }
    }

    /// The user has opened or closed the window during a question. It stays
    /// that way.
    fn overrule<R: Runtime>(app: &AppHandle<R>, now: Leave) {
        if let Some(attention) = app.try_state::<Self>()
            && let Some(before) = attention.changed().as_mut()
        {
            *before = (now, Place::default());
        }
    }

    /// Not to be held while the window is changed: the main thread takes part
    /// in that, and it can be waiting here.
    fn changed(&self) -> std::sync::MutexGuard<'_, Option<(Leave, Place)>> {
        self.changed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Each step is tried even when one before it failed. Not called twice at
    /// the same time: there is only one question.
    fn set<R: Runtime>(&self, window: &tauri::WebviewWindow<R>, wanted: bool) {
        if wanted {
            let hidden = !window.is_visible().unwrap_or(true);
            let before = match window.is_minimized().unwrap_or(false) {
                // On macOS a window in the Dock does not count as visible.
                true if !hidden || cfg!(target_os = "macos") => Leave::Minimized,
                _ if hidden => Leave::Hidden,
                _ => Leave::Open,
            };
            let place = platform::place(window);
            self.changed().get_or_insert((before, place));
            // Above the overlays, too. It does not take the keyboard: what
            // the user is typing elsewhere must not answer the question.
            platform::raise(window);
            let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
            return;
        }
        let before = self.changed().take();
        let Some((before, place)) = before else {
            return;
        };
        let _ = window.request_user_attention(None);
        platform::lower(window, before, place);
    }
}

/// The actions thread ends the app only after the engine closed everything.
fn engine_answered<R: Runtime>(app: &AppHandle<R>) {
    if let Some(layouts) = app.try_state::<Arc<LayoutService>>() {
        layouts.engine_answered();
    }
}

/// Brings the main window to the front, on the screen at `path` if given.
/// Safe on any thread.
pub fn show_main_window<R: Runtime>(app: &AppHandle<R>, path: Option<&str>) {
    let Some(window) = app.get_webview_window(MAIN_WINDOW) else {
        return;
    };
    Attention::overrule(app, Leave::Open);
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

/// Adds the tray icon with its menu and says whether it is there. The app
/// runs without it when the system has no tray.
pub fn create_tray<R: Runtime>(app: &AppHandle<R>) -> bool {
    let present = match build_tray(app) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(%error, "no tray icon; closing the main window will quit");
            false
        }
    };
    app.manage(TrayPresent(AtomicBool::new(present)));
    present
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
    end_after_grace(|| std::process::exit(0));
}

/// Like [`quit`], and starts the app again. An app that hangs is started
/// again, too.
pub fn restart<R: Runtime>(app: &AppHandle<R>) {
    send(app, Job::Restart);
    let app = app.clone();
    end_after_grace(move || {
        // Or the new process would hand over to this one and end.
        tauri_plugin_single_instance::destroy(&app);
        tauri::process::restart(&app.env())
    });
}

/// Ends the process with `end` if it still runs after [`QUIT_GRACE`].
fn end_after_grace(end: impl FnOnce() + Send + 'static) {
    let spawned = std::thread::Builder::new()
        .name("ulo-quit-watchdog".into())
        .spawn(|| {
            std::thread::sleep(QUIT_GRACE);
            tracing::warn!("quitting took too long; ending the process");
            end();
        });
    if spawned.is_err() {
        std::process::exit(0);
    }
}

/// Closes every overlay, but does not wait for one that hangs: used where
/// the process ends right after this returns. Returns whether all of it was
/// done.
pub fn close_overlays(host: &Arc<dyn OverlayService>) -> bool {
    let (sender, closed) = std::sync::mpsc::channel();
    let host = host.clone();
    let spawned = std::thread::Builder::new()
        .name("ulo-close".into())
        .spawn(move || {
            host.shutdown();
            let _ = sender.send(());
        });
    let done = spawned.is_ok() && closed.recv_timeout(QUIT_GRACE).is_ok();
    if !done {
        tracing::warn!("the overlays could not be closed in time");
    }
    done
}

/// Opens folders and pages of the system settings with the program the
/// system has for them.
pub fn open_with_system(what: &std::ffi::OsStr) -> bool {
    // Tauri names its folders in the long form (`\\?\C:\…`), which the
    // Windows shell does not open.
    let what = dunce::simplified(std::path::Path::new(what));
    // The error text names the path.
    open::that_detached(what).is_ok()
}

/// Closing the main window hides it and leaves the overlays running when
/// the "close to tray" setting is on; otherwise it quits the app. Losing
/// focus ends the shortcut editor's recording.
pub fn on_window_event<R: Runtime>(window: &Window<R>, event: &WindowEvent) {
    if window.label() != MAIN_WINDOW {
        return;
    }
    let app = window.app_handle();
    // The shortcut editor holds key presses back only while the user is
    // looking at it. A window in the background or in the tray must never
    // keep the emergency shortcut from working.
    if matches!(
        event,
        WindowEvent::Focused(false) | WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed
    ) {
        send(app, Job::Recording(false));
    }
    let WindowEvent::CloseRequested { api, .. } = event else {
        return;
    };
    // The window is kept in both cases: the overlays have to be closed
    // before the process ends, which `quit` does.
    api.prevent_close();
    Attention::overrule(app, Leave::Hidden);
    platform::hide(window);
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
        // Every end the app knows of comes by here: "Quit", a restart, the
        // system's own way to quit, and the end of the user's session. An
        // app that hangs is ended without it (see `end_after_grace`).
        RunEvent::Exit => {
            if let Some(layouts) = app.try_state::<Arc<LayoutService>>() {
                layouts.last_layout_is_fine();
            }
            if let Some(agents) = app.try_state::<Arc<AgentService>>() {
                agents.close();
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use ulo_core::shortcuts::ShortcutMap;

    use super::*;

    #[test]
    fn every_key_an_accelerator_can_name_has_a_key_code() {
        let keys = every_key();
        for key in keys {
            assert!(
                Code::from_str(&code_name(key)).is_ok(),
                "{key} has no key code"
            );
        }
    }

    fn every_key() -> Vec<Key> {
        let mut keys: Vec<Key> = Vec::new();
        keys.extend(('A'..='Z').map(Key::Letter));
        keys.extend((0..=9).map(Key::Digit));
        keys.extend((1..=24).map(Key::Function));
        keys.extend(NamedKey::ALL.iter().copied().map(Key::Named));
        keys
    }

    /// The virtual key of a scan code on a US keyboard.
    fn us_layout(scan_code: u32) -> Option<u32> {
        let key = every_key()
            .into_iter()
            .find(|key| super::scan_code(*key) == Some(scan_code))?;
        Some(match key {
            Key::Letter(letter) => letter as u32,
            Key::Digit(digit) => 0x30 + u32::from(digit),
            Key::Named(named) => match named {
                NamedKey::Semicolon => 0xBA,
                NamedKey::Equal => 0xBB,
                NamedKey::Comma => 0xBC,
                NamedKey::Minus => 0xBD,
                NamedKey::Period => 0xBE,
                NamedKey::Slash => 0xBF,
                NamedKey::Backquote => 0xC0,
                NamedKey::BracketLeft => 0xDB,
                NamedKey::Backslash => 0xDC,
                NamedKey::BracketRight => 0xDD,
                NamedKey::Quote => 0xDE,
                _ => return None,
            },
            Key::Function(_) => return None,
        })
    }

    #[test]
    fn on_a_us_layout_every_key_registers_as_itself() {
        let mut scan_codes = Vec::new();
        for key in every_key() {
            let physical = Code::from_str(&code_name(key)).expect("code");
            assert_eq!(key_code(key, us_layout), Some(physical), "{key}");
            assert_eq!(key_code(key, |_| None), Some(physical), "{key}");
            scan_codes.extend(scan_code(key));
        }
        // 26 letters, 10 digits, 11 punctuation keys, each at its own place.
        assert_eq!(scan_codes.len(), 47);
        scan_codes.sort_unstable();
        scan_codes.dedup();
        assert_eq!(scan_codes.len(), 47);
    }

    #[test]
    fn another_layout_registers_the_key_at_the_same_place() {
        // German: Y and Z have changed places.
        let german = |scan_code: u32| match scan_code {
            0x15 => Some(u32::from(b'Z')),
            0x2C => Some(u32::from(b'Y')),
            other => us_layout(other),
        };
        assert_eq!(key_code(Key::Letter('Y'), german), Some(Code::KeyZ));
        assert_eq!(key_code(Key::Letter('Z'), german), Some(Code::KeyY));
        assert_eq!(key_code(Key::Letter('H'), german), Some(Code::KeyH));
        // Keys no layout moves are never looked up.
        assert_eq!(
            key_code(Key::Named(NamedKey::Backspace), |_| Some(0)),
            Some(Code::Backspace)
        );
        assert_eq!(key_code(Key::Function(5), |_| Some(0)), Some(Code::F5));

        // A place where the layout has no key we can register is refused.
        let nothing = |_: u32| Some(0);
        assert_eq!(key_code(Key::Letter('Q'), nothing), None);
        let accelerator: Accelerator = "Ctrl+Q".parse().expect("accelerator");
        assert_eq!(plugin_shortcut_in(accelerator, nothing), None);
        assert_eq!(
            plugin_shortcut_in("Ctrl+Y".parse().expect("accelerator"), german),
            Some(Shortcut::new(Some(Modifiers::CONTROL), Code::KeyZ))
        );
    }

    #[test]
    fn combinations_keep_their_modifiers_and_get_distinct_ids() {
        let plugin_shortcut = |accelerator: Accelerator| plugin_shortcut_in(accelerator, |_| None);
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
