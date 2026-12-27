//! Windows: Windows Graphics Capture, Direct3D 11 and Win32 overlay windows,
//! from `ulo_platform_windows`. Whether capture works on this machine is the
//! backend's own answer in its capabilities.

use ulo_core::engine::EventSink;
use ulo_platform_windows::WindowsBackend;

pub type Backend = WindowsBackend;

pub fn create_backend(events: EventSink) -> Backend {
    WindowsBackend::new(events)
}
