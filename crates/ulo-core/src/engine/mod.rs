//! The capture engine: the platform-independent half of every overlay.
//!
//! ```text
//!  Tauri commands (src-tauri)            worker threads, one lock
//!        │
//!        ▼
//!  Engine ── overlay list, lifecycle, validation
//!    ├── SessionManager ── one capture session per source, shared
//!    └── CaptureBackend ── the platform: Windows, macOS, or the fake
//!          ├── CaptureSession   one running capture
//!          └── OverlaySurface   one native overlay window
//! ```
//!
//! # What the engine never does
//!
//! It never sees a frame. A backend moves frames from a session to the
//! surfaces connected to it on its own threads, on the GPU. The engine only
//! says which surface shows which session and how each should look.
//!
//! # Rules every backend keeps
//!
//! **Threads.** The engine calls a backend from worker threads, one call at a
//! time, never from the main thread and never from inside an [`EventSink`]
//! call. A backend may therefore block on its own thread or on the main
//! thread. Backend, sessions and surfaces are `Send`: where the native
//! objects are tied to a thread (Win32 windows, AppKit), the values the
//! engine holds are handles to them.
//!
//! **Sharing.** The engine starts one session per [`SessionKey`] and connects
//! every overlay of that source to it. Windows keeps a small system handle
//! for every session ever started, so a backend must not start sessions of
//! its own behind the engine's back, and must not restart one to change its
//! tuning.
//!
//! **No work without demand.** A surface whose [`SurfaceSpec`] is hidden or
//! frozen is skipped before any GPU work. A session whose
//! [`SessionTuning::demand`] is `None` costs nothing: no frames fetched, no
//! timer running. With no session at all, the backend holds no thread
//! awake and no power or scheduling assertion.
//!
//! **Pacing.** A backend keeps one [`FramePacer`] per connected surface and
//! asks it before drawing, so an overlay never presents faster than its
//! refresh rate, and applies [`AdaptiveRate`] to a session where a still
//! source would otherwise cost something. Late frames are dropped, never queued.
//!
//! **Refusals.** [`CaptureBackend::list_sources`] leaves out what it knows
//! cannot be captured, and [`CaptureBackend::start_session`] still fails
//! cleanly with [`BackendError::SourceRefused`] for anything the system
//! rejects. A failed call leaves nothing running.
//!
//! **Windows are reused.** [`CaptureBackend::release_surface`] puts the
//! native window into a [`SurfacePool`] and
//! [`CaptureBackend::create_surface`] takes it from there, because macOS
//! leaves memory behind for every destroyed overlay window. A reused window
//! shows nothing of its previous content.
//!
//! **Self-capture.** An overlay never appears in a capture made by this app,
//! whatever [`SurfaceSpec::exclude_from_capture`] says. That flag is the
//! user's wish to also stay out of other applications' captures.
//!
//! **Losing things.** When a source goes away or a capture stops, the
//! backend sends [`BackendEvent::SessionEnded`] once and keeps the session
//! object valid until the engine stops it. After a lost graphics device the
//! backend rebuilds its device and its surfaces itself and reports every
//! session as ended with [`SessionEndReason::DeviceLost`]; the engine starts
//! them again.
//!
//! **Getting them back.** The engine looks for a lost source itself, with
//! [`Engine::recover`], and takes one only when it is the same beyond doubt.
//! A backend reports what makes looking worthwhile with
//! [`BackendEvent::DesktopChanged`] and never reconnects anything.
//!
//! **Privacy.** A [`BackendError`] and anything a backend logs carry no
//! window title, application name or path. Those travel only inside
//! [`SensitiveText`].
//!
//! **The user's hands.** A backend moves and resizes an overlay itself while
//! the user drags it, with the arithmetic of [`crate::interact`] (snapping,
//! aspect lock, size limits, monitors of different scales), and reports the
//! result once with [`BackendEvent::SurfaceMoved`]. It draws the floating
//! controls of [`crate::controls`] and reports a press with
//! [`BackendEvent::ControlPressed`]; what a control does is the engine's
//! business. Lengths in [`OverlayStyle`] are logical units.
//!
//! # Coordinates
//!
//! Overlay frames and source bounds are in *desktop pixels*: physical
//! pixels, origin at the top-left corner of the primary monitor, y pointing
//! down, as [`MonitorInfo::bounds`] reports them. No two monitors share a
//! desktop pixel, also where the system places its displays in logical
//! units of different scales ([`crate::desktop::DesktopLayout`]). A backend
//! converts to its system's own space. A crop is in *source pixels* from the source's
//! top-left corner.

mod backend;
mod echo;
pub mod fake;
mod lifecycle;
mod matching;
mod overlay;
mod pacing;
mod pool;
mod runtime;
mod schedule;
mod sessions;
mod source;
mod unavailable;

pub use backend::{
    BackendCapabilities, BackendError, BackendEvent, CaptureBackend, CaptureSession, EventSink,
    OverlaySurface, PermissionState, SessionEndReason, SessionId, SessionKey, SessionTuning,
    SurfaceSpec,
};
pub use echo::EchoWatch;
pub use lifecycle::{Lifecycle, LifecycleError, OverlayState};
pub use matching::{Likeness, SourceCandidate};
pub use overlay::{
    BORDER_WIDTH_MAX, CORNER_RADIUS_MAX, Color, ConfigError, CreateOverlay, DEFAULT_FRAME_BOX,
    EngineSettings, FRAME_MAX_SIDE, FRAME_MIN_SIDE, NAME_MAX_CHARS, OPACITY_PERCENT, OverlayConfig,
    OverlayId, OverlayInfo, OverlayPatch, OverlaySource, OverlayStyle,
};
pub use pacing::{AdaptiveRate, FramePacer, IDLE_STEPS};
pub use pool::SurfacePool;
pub use runtime::{Engine, EngineError, EngineStats};
pub use schedule::RecoverySchedule;
pub use sessions::{Acquired, SessionManager, SharedSession};
pub use source::{CaptureTarget, MonitorInfo, SensitiveText, SourceInfo, SourceList, WindowInfo};
pub use unavailable::{Never, UnavailableBackend};
