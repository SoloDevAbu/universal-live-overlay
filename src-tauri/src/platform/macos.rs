//! macOS. Phase 4M replaces `UnavailableBackend` with the real backend built
//! on `ulo_platform_macos`.

use ulo_core::engine::{EventSink, UnavailableBackend};

pub type Backend = UnavailableBackend;

pub fn create_backend(_events: EventSink) -> Backend {
    UnavailableBackend
}

pub fn is_capture_supported() -> bool {
    ulo_platform_macos::is_capture_supported()
}
