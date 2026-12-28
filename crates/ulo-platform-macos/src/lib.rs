//! macOS implementation: ScreenCaptureKit, Metal and AppKit overlay windows.
//! The crate is empty on every other system.
//!
//! The frame path, which never leaves the GPU:
//!
//! ```text
//! ScreenCaptureKit (or the synthetic source)
//!    │  IOSurface, delivered on the source's own thread
//!    ▼
//! OverlayPresenter ── wraps the IOSurface as a Metal texture (no copy),
//!    │                draws it cropped and scaled into the layer's drawable
//!    ▼
//! CAMetalLayer inside a borderless NSPanel
//! ```
//!
//! [`MacBackend`] puts this path behind the capture engine's platform
//! contract (`ulo_core::engine`): it shares one capture between the overlays
//! of a source, paces each overlay, and reuses overlay windows.
#![cfg(target_os = "macos")]

mod activity;
mod backend;
pub mod capture;
mod desktop;
mod error;
mod frame;
mod gpu;
mod hub;
mod input;
mod main_thread;
mod overlay;
mod pointer;
mod renderer;
pub mod standalone;
mod stats;
pub mod synthetic;
mod watch;

pub use activity::LiveActivity;
pub use backend::{
    BackendDiagnostics, MacBackend, MacBackendOptions, MacSession, MacSurface, SurfaceProbe,
};
pub use desktop::frames_under_global_point;
pub use error::MacError;
pub use frame::{Frame, Surface, host_time_now};
pub use gpu::GpuContext;
/// Proof of running on the main thread, needed to create overlay windows.
pub use objc2::MainThreadMarker;
pub use overlay::{OverlayOptions, OverlayPanel, OverlayPresenter, PresentOutcome};
pub use pointer::{DragKeys, PointerAction};
pub use renderer::{DrawParams, Renderer};
pub use stats::{PresenterStats, StatsSnapshot};

use objc2_foundation::{NSOperatingSystemVersion, NSProcessInfo};

/// Oldest macOS release the capture pipeline supports.
pub const MIN_MACOS_MAJOR: isize = 14;

/// Whether this macOS release offers the ScreenCaptureKit features the app
/// needs. This says nothing about the Screen Recording permission.
pub fn is_capture_supported() -> bool {
    let minimum = NSOperatingSystemVersion {
        majorVersion: MIN_MACOS_MAJOR,
        minorVersion: 0,
        patchVersion: 0,
    };
    NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(minimum)
}

#[cfg(test)]
mod tests {
    #[test]
    fn build_and_test_machines_run_a_supported_release() {
        assert!(super::is_capture_supported());
    }
}
