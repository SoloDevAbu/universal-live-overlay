//! The single place where the app crate chooses a platform implementation.
//! Each system has its own file, so the Windows and macOS tracks never edit
//! the same lines.
//!
//! Every file provides `create_backend`, which builds that system's
//! [`ulo_core::engine::CaptureBackend`] on the main thread during app setup,
//! `pointer`, which overlay frames the mouse pointer is over, and
//! `layout_virtual_key`, the keyboard layout's answer for global shortcuts,
//! `raise` and `lower`, which show a window above all others without giving
//! it the keyboard and take that back, and `hide` for such a window.
//! Whether capture works is the backend's own answer
//! ([`ulo_core::engine::BackendCapabilities`]), so the app has one source
//! for it.

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod imp;
#[cfg(not(any(windows, target_os = "macos")))]
#[path = "other.rs"]
mod imp;
#[cfg(windows)]
#[path = "windows.rs"]
mod imp;

pub use imp::{create_backend, hide, layout_virtual_key, lower, pointer, raise, window_in_front};

/// How a window was before [`raise`], and where [`lower`] puts it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowBefore {
    Shown {
        /// The window that was in front of it, where the system tells.
        behind: Option<isize>,
    },
    Minimized,
    Hidden,
}

/// `raise` where showing a window does not make it the active one.
#[cfg(not(windows))]
fn tauri_raise<R: tauri::Runtime>(window: &tauri::WebviewWindow<R>) {
    // Each step is tried even when one before it failed.
    let _ = window.unminimize();
    // The user can be on another desktop than the one it was left on.
    let _ = window.set_visible_on_all_workspaces(true);
    let _ = window.show();
    let _ = window.set_always_on_top(true);
}

#[cfg(not(windows))]
fn tauri_lower<R: tauri::Runtime>(window: &tauri::WebviewWindow<R>, before: WindowBefore) {
    let _ = window.set_always_on_top(false);
    let _ = window.set_visible_on_all_workspaces(false);
    match before {
        WindowBefore::Shown { .. } => {}
        WindowBefore::Minimized => drop(window.minimize()),
        WindowBefore::Hidden => drop(window.hide()),
    }
}

/// The pointer as Tauri reports it: physical pixels from the top-left corner
/// of the primary monitor, which on Windows are the engine's desktop pixels.
#[cfg(not(target_os = "macos"))]
fn tauri_pointer<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Option<crate::actions::Pointer> {
    let position = app.cursor_position().ok()?;
    Some(crate::actions::Pointer::at_pixel(ulo_core::Point {
        x: position.x.floor() as i32,
        y: position.y.floor() as i32,
    }))
}
