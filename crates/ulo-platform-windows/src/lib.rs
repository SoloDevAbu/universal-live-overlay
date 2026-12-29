//! Windows implementation: Windows Graphics Capture, Direct3D 11 / DXGI and
//! Win32 overlay windows. The crate is empty on every other system.
//!
//! The frame path is: a capture source hands out a GPU texture, the overlay
//! surface draws it into a flip-model swap chain, DirectComposition shows the
//! swap chain in a borderless window. A frame is never copied to system memory
//! on that path. [`diagnostics`] can read pixels back, for tests only.
#![cfg(windows)]

pub mod attention;
pub mod backend;
pub mod capture;
mod compare;
pub mod diagnostics;
mod error;
mod event;
pub mod frame;
pub mod gpu;
mod input;
pub mod keyboard;
pub mod metrics;
pub mod overlay;
mod runtime;
mod sources;
pub mod surface;
pub mod synthetic;
pub mod time;
pub mod window;

pub use backend::{WindowsBackend, WindowsSession, WindowsSurface};
pub use capture::{CaptureOptions, CaptureTarget, WgcSession, is_capture_supported};
pub use error::{PlatformError, Result};
pub use frame::{Frame, FrameSource, PixelSize};
pub use gpu::{AdapterKind, AdapterPreference, GpuDevice};
pub use overlay::{Overlay, OverlayConfig, PresentedFrame};
pub use runtime::{BackendStats, Presentation, SurfaceProbe};
pub use surface::{DrawLook, OverlaySurface, SourceCrop};
pub use synthetic::{SyntheticPattern, SyntheticSource};
pub use time::QpcTime;
pub use window::{OverlayWindow, WindowRect};
