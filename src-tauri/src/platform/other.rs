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

pub fn is_capture_supported() -> bool {
    false
}
