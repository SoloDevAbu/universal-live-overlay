//! Windows. Phase 4W replaces `UnavailableBackend` with the real backend
//! built on `ulo_platform_windows`.

use ulo_core::engine::{EventSink, UnavailableBackend};

pub type Backend = UnavailableBackend;

pub fn create_backend(_events: EventSink) -> Backend {
    UnavailableBackend
}

pub fn is_capture_supported() -> bool {
    ulo_platform_windows::is_capture_supported()
}
