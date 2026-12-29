//! Every other system, which means development on Linux. Nothing is shipped
//! from here. A debug build runs on the fake backend with made-up sources, so
//! the interface can be developed against real commands and events; a
//! release build has no capture at all.

use ulo_core::engine::EventSink;

#[cfg(debug_assertions)]
pub type Backend = ulo_core::engine::fake::FakeBackend;
#[cfg(not(debug_assertions))]
pub type Backend = ulo_core::engine::UnavailableBackend;

#[cfg(debug_assertions)]
pub fn create_backend(events: EventSink) -> Backend {
    Backend::with_sample_sources(events)
}

#[cfg(not(debug_assertions))]
pub fn create_backend(_events: EventSink) -> Backend {
    ulo_core::engine::UnavailableBackend
}

/// Where the pointer is. Desktop pixels are one place each here.
pub fn pointer<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Option<crate::actions::Pointer> {
    super::tauri_pointer(app)
}

/// Hotkeys are registered by physical key here; the layout plays no part.
pub fn layout_virtual_key(_scan_code: u32) -> Option<u32> {
    None
}

pub fn raise<R: tauri::Runtime>(window: &tauri::WebviewWindow<R>) {
    super::tauri_raise(window);
}

pub fn lower<R: tauri::Runtime>(
    window: &tauri::WebviewWindow<R>,
    how: super::Leave,
    _place: Place,
) {
    super::tauri_lower(window, how);
}

pub fn hide<R: tauri::Runtime>(window: &tauri::Window<R>) {
    let _ = window.hide();
}

/// The system does not tell what is around a window.
#[derive(Debug, Clone, Copy, Default)]
pub struct Place {}

pub fn place<R: tauri::Runtime>(_window: &tauri::WebviewWindow<R>) -> Place {
    Place {}
}
