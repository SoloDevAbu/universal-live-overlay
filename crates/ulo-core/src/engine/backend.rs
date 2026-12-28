//! The contract between the engine and a platform: three traits and the
//! plain data that passes through them. The rules every implementation must
//! keep are listed in the [module documentation](crate::engine).

use crate::desktop::DesktopLayout;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::controls::OverlayControl;
use crate::engine::overlay::{OverlayId, OverlayStyle};
use crate::engine::source::{CaptureTarget, SensitiveText, SourceInfo, SourceList};
use crate::forward::InputRefusal;
use crate::geometry::{Rect, Size};
use crate::refresh::RefreshRate;
use crate::view::ViewSpec;

/// Names one capture session in events. Given out by the engine and never
/// used twice, so an event for a session that is already gone is recognized.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SessionId(pub u64);

/// What decides whether two overlays can share a capture session. The crop is
/// deliberately not part of it: cropping happens when a frame is drawn, so
/// any number of regions of one source cost one capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionKey {
    pub target: CaptureTarget,
    /// Draw the mouse pointer into the captured frames.
    pub show_cursor: bool,
}

/// How hard a capture session has to work right now. The engine sends a new
/// one whenever the answer changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionTuning {
    /// The fastest refresh rate any connected overlay currently presents at.
    /// `None` means every connected overlay is hidden, frozen or lost: the
    /// session must then cost nothing, without being ended, and must deliver
    /// a current frame promptly when a demand returns.
    pub demand: Option<RefreshRate>,
    /// Whether the session may slow down while the source is not changing,
    /// see [`crate::engine::AdaptiveRate`].
    pub adaptive: bool,
    /// Upper limit for the captured resolution in percent of the source's own
    /// (25 to 100). A backend that cannot scale at capture ignores it.
    pub resolution_scale_percent: u8,
}

/// Everything a backend needs to place and draw one overlay. The engine
/// always sends the whole description, and a backend acts on the fields that
/// differ from the description it was given last, never on how they differ
/// from the window as it is now. Otherwise a window the user has just
/// dragged would jump back whenever an unrelated field changes, because the
/// engine hears of the drag ([`BackendEvent::SurfaceMoved`]) a moment later.
/// Later phases add fields, which is why it cannot be built outside this
/// crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SurfaceSpec {
    /// Where the overlay is on the desktop, in desktop pixels.
    pub frame: Rect,
    /// The part of the source to show, in source pixels from the source's
    /// top-left corner. `None` shows all of it. The source can change size at
    /// any time, so a backend limits the crop to the frame it is drawing.
    pub crop: Option<Rect>,
    /// 10 to 100.
    pub opacity_percent: u8,
    /// Mouse input passes through to whatever is underneath.
    pub click_through: bool,
    pub always_on_top: bool,
    /// The user wants this overlay kept out of other applications' screen
    /// captures. Independent of this flag, an overlay must never show up in
    /// the app's own captures.
    pub exclude_from_capture: bool,
    /// `false` takes the overlay off the screen. No frame is drawn for it.
    pub visible: bool,
    /// `true` keeps the last drawn frame on screen. No new frame is drawn.
    pub frozen: bool,
    /// Upper limit for how often the overlay presents, see
    /// [`crate::engine::FramePacer`].
    pub refresh_rate: RefreshRate,
    /// Corners, border, shadow and background. Lengths are logical units: a
    /// backend multiplies them by the scale of the monitor the overlay is on.
    pub style: OverlayStyle,
    /// Fit, magnification and pan. A backend passes it to
    /// [`crate::view::layout`] with every frame it draws.
    pub view: ViewSpec,
    /// A resize by the user keeps the overlay's proportions.
    pub aspect_locked: bool,
    /// A move or resize by the user snaps to monitor edges and other overlays.
    pub snap: bool,
    /// From how far it snaps, in logical units.
    pub snap_distance: u8,
    /// Show the floating controls while the pointer is on the overlay.
    pub show_controls: bool,
    /// What the pointer does on the picture goes to the source, see
    /// [`crate::forward`]. Never `true` together with `click_through`. An
    /// overlay that is hidden, frozen or not connected to a session
    /// forwards nothing.
    pub interactive: bool,
    /// The source did not take the last input. The pointer over the picture
    /// says so.
    pub input_refused: bool,
}

impl SurfaceSpec {
    /// This description with what holds for all overlays applied: the
    /// distance they snap from, or `None` while nothing snaps.
    pub(crate) fn with_snapping(mut self, distance: Option<u8>) -> Self {
        match distance {
            Some(distance) => self.snap_distance = distance,
            None => self.snap = false,
        }
        self
    }
}

/// What the running system can do. The interface uses it to hide or explain
/// options instead of offering something that will fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub struct BackendCapabilities {
    /// Whether capture works at all on this system.
    pub capture_supported: bool,
    /// Whether the mouse pointer can be left out of captured frames.
    pub can_hide_cursor: bool,
    /// Whether an overlay can be kept out of other applications' captures.
    pub can_exclude_from_capture: bool,
    /// Whether the user has to grant a permission before capture works.
    pub needs_permission: bool,
    /// Whether what the pointer does on an overlay can be passed on to its
    /// source (interactive mode).
    pub can_forward_input: bool,
    /// Whether the user has to grant a permission before that works. It is
    /// another one than the permission to capture.
    pub input_needs_permission: bool,
}

impl BackendCapabilities {
    /// A system without any capture.
    pub const NONE: Self = Self {
        capture_supported: false,
        can_hide_cursor: false,
        can_exclude_from_capture: false,
        needs_permission: false,
        can_forward_input: false,
        input_needs_permission: false,
    };
}

/// Whether the user has given the app a permission: to capture the screen, or
/// to send input to other applications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum PermissionState {
    Granted,
    Denied,
}

/// Why a capture session ended without the engine stopping it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum SessionEndReason {
    /// The window was closed or the monitor was disconnected.
    SourceClosed,
    /// The system stopped the capture, for example because the user revoked
    /// the permission.
    StoppedBySystem,
    /// The graphics device was lost. The backend rebuilds its device and
    /// surfaces by itself; the engine starts the session again.
    DeviceLost,
    /// Anything else.
    Failed,
    /// The overlay comes from a saved layout and its source was not found
    /// beyond doubt. Only the engine uses this; no session ends for it.
    NotRestored,
}

/// Something a backend tells the engine on its own initiative.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendEvent {
    /// A session stopped delivering frames for good. The engine still calls
    /// [`CaptureBackend::stop_session`] for it.
    SessionEnded {
        session: SessionId,
        reason: SessionEndReason,
    },
    /// The source of a session changed its size in pixels.
    SourceResized { session: SessionId, size: Size },
    /// The user moved or resized an overlay directly, or the system did. A
    /// backend keeps such a resize within the size limits of an overlay
    /// ([`crate::engine::FRAME_MIN_SIDE`] to [`crate::engine::FRAME_MAX_SIDE`]).
    /// Sent once, when the user lets go, with the frame the window has then:
    /// the window is already there, and nothing in between is of interest
    /// to anyone but the backend.
    SurfaceMoved { overlay: OverlayId, frame: Rect },
    /// The user pressed one of the floating controls on an overlay. The
    /// backend changes nothing itself; the engine does what the control
    /// stands for and sends the overlay's new description.
    ControlPressed {
        overlay: OverlayId,
        control: OverlayControl,
    },
    /// What became of a press or a scroll the user made on an interactive
    /// overlay: the source took it, or why it did not. Sent when that
    /// changes, not for every input.
    InputOutcome {
        overlay: OverlayId,
        refused: Option<InputRefusal>,
    },
    /// Monitors were connected, disconnected, moved or changed their
    /// resolution or scale, or the computer woke up. Sent after the system
    /// made the change; several in a row are fine. The backend puts its
    /// windows back where their descriptions say first, in case the system
    /// moved them.
    DesktopChanged,
}

/// Where a backend sends its [`BackendEvent`]s. Cheap to clone and usable
/// from any thread. Sending never blocks and never calls back into the
/// backend; the engine handles the event later on another thread.
#[derive(Clone)]
pub struct EventSink(Arc<dyn Fn(BackendEvent) + Send + Sync>);

impl EventSink {
    pub fn new(handler: impl Fn(BackendEvent) + Send + Sync + 'static) -> Self {
        Self(Arc::new(handler))
    }

    /// A sink that drops every event.
    pub fn discard() -> Self {
        Self::new(|_| {})
    }

    pub fn send(&self, event: BackendEvent) {
        (self.0)(event);
    }
}

impl fmt::Debug for EventSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EventSink")
    }
}

/// A failure inside a backend. The engine logs these, so no variant may carry
/// a window title, an application name or any other screen content.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BackendError {
    #[error("capture is not available on this system")]
    Unsupported,
    #[error("the permission to capture the screen has not been granted")]
    PermissionDenied,
    #[error("the permission to send input to other applications has not been granted")]
    InputPermissionDenied,
    #[error("the capture source does not exist")]
    SourceNotFound,
    /// The source exists but the system will not capture it: a protected
    /// window, a window of a kind the capture API rejects, and so on.
    #[error("the system refused to capture this source")]
    SourceRefused,
    #[error("the graphics device was lost")]
    DeviceLost,
    /// Anything else. The text says what was being done and carries system
    /// error codes at most.
    #[error("{0}")]
    Failed(String),
}

/// A platform's capture and overlay implementation.
///
/// The engine is the only caller. It calls from worker threads, one call at a
/// time, and never from the application's main thread, so an implementation
/// may hand work to the main thread or to its own thread and wait for it.
pub trait CaptureBackend: Send {
    type Session: CaptureSession;
    type Surface: OverlaySurface;

    /// What this system can do. Cheap, and the same for as long as the app runs.
    fn capabilities(&self) -> BackendCapabilities;

    /// Reads the permission state. Never shows a prompt.
    fn permission(&self) -> PermissionState;

    /// Asks the user for the permission, once, and returns the state
    /// afterwards. On macOS a new grant only counts after a restart.
    fn request_permission(&mut self) -> PermissionState;

    /// Whether the app may send input to other applications. Never shows a
    /// prompt. `Granted` where [`BackendCapabilities::input_needs_permission`]
    /// is `false`.
    fn input_permission(&self) -> PermissionState {
        PermissionState::Granted
    }

    /// Asks the user for that permission and returns the state afterwards.
    /// Called only when the user has asked for interactive mode.
    fn request_input_permission(&mut self) -> PermissionState {
        self.input_permission()
    }

    /// Waits until the sources got the input they were still to get, for at
    /// most `timeout`. Called before the process ends.
    fn finish_input(&mut self, timeout: Duration) {
        let _ = timeout;
    }

    /// Where the monitors are in desktop pixels and which part of each the
    /// system leaves free (no taskbar, menu bar or Dock), for putting
    /// overlays where the user can reach them. Needs no permission and does
    /// not read the list of windows. `None` when the backend cannot say;
    /// the engine then works with the monitors of
    /// [`CaptureBackend::list_sources`] and takes each as free all over.
    fn desktop_layout(&mut self) -> Option<DesktopLayout> {
        None
    }

    /// Lists what can be captured. Windows that are known not to be
    /// capturable are left out: the app's own windows and overlays, tool
    /// windows, windows without a size. A listed window can still be refused
    /// when its capture starts.
    fn list_sources(&mut self) -> Result<SourceList, BackendError>;

    /// Describes one source, or fails with [`BackendError::SourceNotFound`].
    fn source_info(&mut self, target: CaptureTarget) -> Result<SourceInfo, BackendError>;

    /// Starts capturing. `id` names the session in every later
    /// [`BackendEvent`]. Fails with [`BackendError::SourceRefused`] when the
    /// system rejects the source, and leaves nothing running when it fails.
    fn start_session(
        &mut self,
        id: SessionId,
        key: &SessionKey,
        tuning: &SessionTuning,
    ) -> Result<Self::Session, BackendError>;

    /// Stops a session and frees what it holds. Surfaces still connected to
    /// it are disconnected and keep their last frame. Also called for a
    /// session that already ended by itself.
    fn stop_session(&mut self, session: Self::Session);

    /// Creates an overlay window as `spec` describes it, empty until its
    /// first frame. May hand out a pooled surface from an earlier
    /// [`CaptureBackend::release_surface`]; it must then show nothing of its
    /// earlier content. `overlay` names the surface in events.
    fn create_surface(
        &mut self,
        overlay: OverlayId,
        spec: &SurfaceSpec,
    ) -> Result<Self::Surface, BackendError>;

    /// Takes an overlay off the screen for good. The backend may keep the
    /// native window in a pool for [`CaptureBackend::create_surface`] instead
    /// of destroying it, see [`crate::engine::SurfacePool`].
    fn release_surface(&mut self, surface: Self::Surface);

    /// Makes `surface` show the frames of `session`, from the next frame on.
    /// The engine connects a surface to at most one session at a time. Fails
    /// when the session has ended. When this fails the surface is connected
    /// to nothing.
    fn connect(
        &mut self,
        session: &mut Self::Session,
        surface: &mut Self::Surface,
    ) -> Result<(), BackendError>;

    /// Stops `surface` showing `session`. It keeps its last frame. Does
    /// nothing when the two are not connected or the session has ended.
    fn disconnect(&mut self, session: &mut Self::Session, surface: &mut Self::Surface);
}

/// One running capture of a monitor or window, shared by every overlay that
/// shows it.
pub trait CaptureSession: Send {
    /// Size of the source in pixels when the session started. Later changes
    /// arrive as [`BackendEvent::SourceResized`].
    fn source_size(&self) -> Size;

    /// Takes a new demand. Must be cheap: the engine calls it whenever an
    /// overlay is hidden, shown, frozen or changes its rate.
    fn tune(&mut self, tuning: &SessionTuning) -> Result<(), BackendError>;

    /// Why the session stopped delivering frames, or `None` while it runs.
    /// The matching [`BackendEvent::SessionEnded`] reaches the engine later,
    /// on another thread; the engine asks here before it lets a new overlay
    /// join the session, so nothing is ever connected to a dead capture.
    /// Must be cheap and must not block.
    fn ended(&self) -> Option<SessionEndReason>;

    /// The title a captured window had when it was last looked at, about a
    /// second ago at most while the session has a demand. Also after the
    /// window was closed: this is what the engine then looks for, and a
    /// title from the start of the capture could by now belong to another
    /// window. `None` when the backend does not follow it. Must be cheap and
    /// must not block.
    fn source_title(&self) -> Option<SensitiveText> {
        None
    }
}

/// One native overlay window and what it draws into.
pub trait OverlaySurface: Send {
    /// Brings the overlay in line with `spec`, acting on what differs from
    /// the description applied before (see [`SurfaceSpec`]). When it fails
    /// the overlay may be left between the old and the new description; the
    /// engine then applies the old one again.
    fn apply(&mut self, spec: &SurfaceSpec) -> Result<(), BackendError>;
}
