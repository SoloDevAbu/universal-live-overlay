//! macOS: ScreenCaptureKit capture and Metal overlay panels, from
//! `ulo_platform_macos`.

use ulo_core::engine::EventSink;

pub type Backend = ulo_platform_macos::MacBackend;

/// Builds the backend. It touches neither the screen nor the GPU until the
/// first overlay is created, and asks for no permission by itself.
pub fn create_backend(events: EventSink) -> Backend {
    Backend::new(events)
}

/// Where the pointer is, in desktop pixels.
///
/// Tauri reports it as global points multiplied by the primary display's
/// scale. With displays of different scaling that is not where the engine
/// has an overlay, so the points are recovered and mapped the way the
/// backend maps a frame: by the scale of the display the pointer is on.
pub fn pointer<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Option<ulo_core::Point> {
    let position = app.cursor_position().ok()?;
    let scale = app.primary_monitor().ok()??.scale_factor();
    if !(scale.is_finite() && scale > 0.0) {
        return None;
    }
    Some(ulo_platform_macos::global_points_to_desktop_pixels(
        position.x / scale,
        position.y / scale,
    ))
}

/// Hotkeys are registered by physical key on macOS; the layout plays no part.
pub fn layout_virtual_key(_scan_code: u32) -> Option<u32> {
    None
}
