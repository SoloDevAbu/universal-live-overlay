//! macOS: ScreenCaptureKit capture and Metal overlay panels, from
//! `ulo_platform_macos`.

use ulo_core::engine::EventSink;

pub type Backend = ulo_platform_macos::MacBackend;

/// Builds the backend. It touches neither the screen nor the GPU until the
/// first overlay is created, and asks for no permission by itself.
pub fn create_backend(events: EventSink) -> Backend {
    Backend::new(events)
}
