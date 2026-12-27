//! Windows. Phase 4W replaces `UnavailableBackend` with the real backend, which
//! reports `capture_supported` from `ulo_platform_windows::is_capture_supported()`,
//! built on `ulo_platform_windows`.

use ulo_core::engine::{EventSink, UnavailableBackend};

pub type Backend = UnavailableBackend;

pub fn create_backend(_events: EventSink) -> Backend {
    UnavailableBackend
}
