//! The single place where the app crate chooses a platform implementation.
//! Each system has its own file, so the Windows and macOS tracks never edit
//! the same lines.
//!
//! Every file provides `create_backend`, which builds that system's
//! [`ulo_core::engine::CaptureBackend`] on the main thread during app setup,
//! `pointer`, which overlay frames the mouse pointer is over, and
//! `layout_virtual_key`, the keyboard layout's answer for global shortcuts.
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

pub use imp::{create_backend, layout_virtual_key, pointer};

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
