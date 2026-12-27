//! The single place where the app crate chooses a platform implementation.
//! Each system has its own file, so the Windows and macOS tracks never edit
//! the same lines.
//!
//! Every file provides the same two functions:
//! - `create_backend`: builds that system's [`ulo_core::engine::CaptureBackend`],
//!   on the main thread, during app setup;
//! - `is_capture_supported`: whether the system offers the capture API.

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod imp;
#[cfg(not(any(windows, target_os = "macos")))]
#[path = "other.rs"]
mod imp;
#[cfg(windows)]
#[path = "windows.rs"]
mod imp;

pub use imp::{create_backend, is_capture_supported};
