//! macOS: ScreenCaptureKit capture and Metal overlay panels, from
//! `ulo_platform_macos`.

use ulo_core::engine::EventSink;

pub type Backend = ulo_platform_macos::MacBackend;

/// Builds the backend. It touches neither the screen nor the GPU until the
/// first overlay is created, and asks for no permission by itself.
pub fn create_backend(events: EventSink) -> Backend {
    Backend::new(events)
}

/// Where the pointer is.
///
/// Tauri reports it as global points multiplied by the primary display's
/// scale, so the points are recovered. The answer is given in points, not
/// in desktop pixels: with displays of different scaling the pixel
/// rectangles of two displays can overlap, and a pixel position would then
/// also be inside an overlay frame on the other display.
pub fn pointer<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Option<crate::actions::Pointer> {
    let position = app.cursor_position().ok()?;
    let scale = app.primary_monitor().ok()??.scale_factor();
    if !(scale.is_finite() && scale > 0.0) {
        return None;
    }
    Some(crate::actions::Pointer::new(
        ulo_platform_macos::frames_under_global_point(position.x / scale, position.y / scale),
    ))
}

/// Hotkeys are registered by physical key on macOS; the layout plays no part.
pub fn layout_virtual_key(_scan_code: u32) -> Option<u32> {
    None
}

/// The window becomes the first of the app, which stays in the background.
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
