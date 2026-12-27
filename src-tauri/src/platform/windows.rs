//! Windows: Windows Graphics Capture, Direct3D 11 and Win32 overlay windows,
//! from `ulo_platform_windows`. Whether capture works on this machine is the
//! backend's own answer in its capabilities.

use ulo_core::engine::EventSink;
use ulo_platform_windows::WindowsBackend;

pub type Backend = WindowsBackend;

pub fn create_backend(events: EventSink) -> Backend {
    WindowsBackend::new(events)
}

/// Where the pointer is. Desktop pixels are one place each here.
pub fn pointer<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Option<crate::actions::Pointer> {
    super::tauri_pointer(app)
}

/// The virtual key the physical key with `scan_code` has in the current
/// keyboard layout; `Some(0)` when it has none. Hotkeys are registered by
/// virtual key on Windows.
pub fn layout_virtual_key(scan_code: u32) -> Option<u32> {
    Some(ulo_platform_windows::keyboard::virtual_key_for_scan_code(
        scan_code,
    ))
}
