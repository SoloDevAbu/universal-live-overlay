//! The overlay thread: the one thread that owns every overlay window, every
//! capture session and the graphics device of the engine backend.
//!
//! Win32 windows and the Direct3D immediate context belong to a thread, so
//! everything native lives here and the values the engine holds
//! ([`crate::backend`]) are handles that send work to this thread and wait
//! for the answer.
//!
//! The thread sleeps in one wait, on:
//!
//! - the job event: the engine asked for something;
//! - the frame event, shared by all capture sessions: a source changed;
//! - one timer: an overlay's next frame is due by its refresh rate, a
//!   source owes a current frame, or it is time to look at the titles of the
//!   captured windows;
//! - the swap chains that are holding a frame back because the compositor
//!   has not taken their previous one yet;
//! - the message queue of the overlay windows.
//!
//! Nothing polls for frames. With no overlay showing a changing source none
//! of these is signalled, except for one look at the title of each captured
//! window every [`TITLE_INTERVAL`].

use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ulo_core::controls::{self, ControlLayout, OverlayControl};
use ulo_core::desktop::DesktopLayout;
use ulo_core::engine::{
    BackendCapabilities, BackendError, BackendEvent, CaptureTarget as SourceTarget, EchoWatch,
    EventSink, FramePacer, OverlayId, SensitiveText, SessionEndReason, SessionId, SessionKey,
    SessionTuning, SourceInfo, SourceList, SurfacePool, SurfaceSpec,
};
use ulo_core::forward::{
    Forwarder, InputTarget, Interaction, PointerButton, SourceInput, SourceMap,
};
use ulo_core::interact::{Drag, DragOptions, GRIP_WIDTH, Grip, ReportedFrames, grip_at, scaled};
use ulo_core::shadow::ShadowLayout;
use ulo_core::{Point, Rect, RefreshRate, Size};
use windows::Foundation::Metadata::ApiInformation;
use windows::Win32::Foundation::{HANDLE, WAIT_FAILED, WAIT_OBJECT_0};
use windows::Win32::UI::WindowsAndMessaging::{
    IsIconic, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, QS_ALLINPUT,
};
use windows::core::h;

use crate::capture::{
    CaptureOptions, CaptureTarget, ChangedRegion, WgcSession, ask_to_capture_without_border,
    is_capture_supported, reports_changed_regions,
};
use crate::compare::FrameComparer;
use crate::diagnostics::{Image, read_texture};
use crate::error::PlatformError;
use crate::event::{WakeEvent, WakeTimer};
use crate::frame::{Frame, FrameSource, PixelSize};
use crate::gpu::{AdapterKind, AdapterPreference, GpuDevice};
use crate::input::{WindowInput, holds, keys_in, window_hit};
use crate::overlay::pump_messages;
use crate::sources;
use crate::surface::{DrawLook, OverlaySurface, SourceCrop, copy_frame, copy_frame_reusing};
use crate::time::QpcTime;
use crate::window::{
    HeldKeys, OverlayWindow, PointerAction, PointerEvent, ShadowWindow, WindowRect,
    desktop_change_waits, drag_keys, is_released_elsewhere, show_cursor_for,
    show_forwarding_cursor, take_desktop_change, take_pointer_events,
    use_physical_pixels_on_this_thread,
};

/// The title a captured window had when it was last looked at.
pub(crate) type SharedTitle = Arc<Mutex<Option<SensitiveText>>>;

/// What the engine's handle of a session needs to know about it.
#[derive(Debug)]
pub(crate) struct StartedSession {
    pub source_size: Size,
    /// Tells that the capture has ended, see [`decode`].
    pub ended: Arc<AtomicU8>,
    pub title: SharedTitle,
}

/// How often the titles of captured windows are read. After a window was
/// closed the engine looks for one with the title it had last.
const TITLE_INTERVAL: Duration = Duration::from_secs(1);
/// The same while no overlay shows any of them.
const TITLE_INTERVAL_UNSEEN: Duration = Duration::from_secs(5);

/// Work for the overlay thread.
pub(crate) type Job = Box<dyn FnOnce(&mut Runtime) + Send>;

/// The most handles one wait can take, less the one the message queue uses.
const MAX_WAIT_HANDLES: usize = 63;
/// The job event, the frame event, the timer and the device-removed event.
const FIXED_HANDLES: usize = 4;
/// How often swap chains that did not fit into the wait are looked at.
const CROWDED_POLL_MS: u32 = 2;
/// How long a source that owes a current frame gets to deliver one by itself
/// before it is made to. A source that is changing does so within a frame.
const FRESH_FRAME_WAIT: Duration = Duration::from_millis(50);
/// How long to wait before asking again after the source could not be made
/// to deliver a current frame.
const FRESH_FRAME_RETRY: Duration = Duration::from_secs(1);
/// How long a source that was asked for a current frame gets to deliver it.
/// One that stands still sometimes sends nothing, and then only a new
/// capture of it brings its picture.
const FRESH_FRAME_ANSWER: Duration = Duration::from_millis(60);
/// How long after a capture was started anew it is not started again, unless
/// an overlay has nothing to show without. Windows keeps a small handle for
/// every capture ever started, and an overlay that is resized by hand is
/// owed a picture many times a second. Until then the picture is stretched.
const RESTART_PAUSE: Duration = Duration::from_millis(300);

/// How long an overlay that was just frozen waits for the frame it stops
/// on. A source that stands still may only send one to a new capture.
const FREEZE_FRAME_WAIT: Duration = Duration::from_millis(300);
/// How much longer it waits when that frame is here but not drawn yet.
const FREEZE_FRAME_GRACE: Duration = Duration::from_millis(100);
/// How long after an overlay presented a frame a change of the screen at
/// its place is taken for that frame becoming visible. A present reaches
/// the screen within a few refreshes.
const OWN_PRESENT_WINDOW: Duration = Duration::from_millis(250);
/// How long a monitor capture hands on every frame after it was started or
/// asked for a current frame, whatever the frame says has changed.
const ACCEPT_ALL_FOR: Duration = Duration::from_millis(300);
/// How long a pooled window may take to finish showing its last frame
/// before it is given up for a new one. A few refreshes.
const REUSE_WAIT: Duration = Duration::from_millis(100);
/// How long after a device loss left the overlays on the software renderer
/// a real GPU is looked for again, and the longest the wait grows to when it
/// stays away. The wait doubles each time.
const HARDWARE_PROBE_FIRST: Duration = Duration::from_secs(5);
const HARDWARE_PROBE_LONGEST: Duration = Duration::from_secs(300);
/// How long after the last word of a change of the monitors the overlays
/// are put back in their places: the desktop first moves windows around
/// itself.
const DESKTOP_SETTLE: Duration = Duration::from_millis(500);
/// Buffer size of a window while it waits in the pool, so an idle window
/// holds no overlay-sized memory.
const POOLED_SIDE: u32 = 8;
/// A limit below the rate asked for leaves room for the jitter of the
/// system's own frame timing; the overlay's pacer makes the rate exact.
const UPDATE_INTERVAL_PERCENT: u32 = 80;
/// Dots per inch at 100 % scaling.
const BASE_DPI: u32 = 96;

/// How the handles in [`crate::backend`] reach the overlay thread.
#[derive(Debug, Clone)]
pub(crate) struct Link {
    jobs: Sender<Job>,
    wake: Arc<WakeEvent>,
}

impl Link {
    /// Runs `job` on the overlay thread and waits for its result.
    pub(crate) fn call<R: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Runtime) -> R + Send + 'static,
    ) -> Result<R, BackendError> {
        let (reply, result) = mpsc::sync_channel(1);
        self.jobs
            .send(Box::new(move |runtime| {
                let _ = reply.send(job(runtime));
            }))
            .map_err(|_| stopped())?;
        self.wake.set();
        result.recv().map_err(|_| stopped())
    }
}

fn stopped() -> BackendError {
    BackendError::Failed("the overlay thread has stopped".into())
}

fn released() -> BackendError {
    BackendError::Failed("the surface was released".into())
}

/// A platform error as the engine sees it. The text carries what was being
/// done and system error codes, never anything from the screen.
pub(crate) fn backend_error(error: PlatformError) -> BackendError {
    match error {
        PlatformError::CaptureUnsupported => BackendError::Unsupported,
        PlatformError::DeviceLost => BackendError::DeviceLost,
        PlatformError::SourceLost => BackendError::SourceNotFound,
        other => BackendError::Failed(other.to_string()),
    }
}

/// Starts the overlay thread. Returns the way to reach it, the thread
/// itself and what this system can do.
pub(crate) fn spawn(
    events: EventSink,
) -> std::io::Result<(Link, JoinHandle<()>, BackendCapabilities)> {
    let wake = Arc::new(WakeEvent::new().map_err(std::io::Error::other)?);
    let (jobs, queue) = mpsc::channel::<Job>();
    let (started, start) = mpsc::sync_channel(1);
    let thread_wake = Arc::clone(&wake);
    let thread = std::thread::Builder::new()
        .name("ulo-overlays".into())
        .spawn(move || {
            // Before any window exists, so every size on this thread is in
            // physical pixels from the start.
            use_physical_pixels_on_this_thread();
            // Early, so that the answer is there before the first capture.
            ask_to_capture_without_border();
            match Runtime::new(events) {
                Ok(runtime) => {
                    let _ends_the_app = EndsAppOnPanic;
                    let _ = started.send(Ok(capabilities()));
                    runtime.run(&queue, &thread_wake);
                }
                Err(error) => {
                    let _ = started.send(Err(error.to_string()));
                }
            }
        })?;
    match start.recv() {
        Ok(Ok(capabilities)) => Ok((Link { jobs, wake }, thread, capabilities)),
        Ok(Err(message)) => Err(std::io::Error::other(message)),
        Err(_) => Err(std::io::Error::other("the overlay thread did not start")),
    }
}

/// Ends the process when the overlay thread panics. Every overlay and
/// capture is gone then and none can be made any more; the user can start an
/// app that has ended again, but not see why one that runs shows nothing.
struct EndsAppOnPanic;

impl Drop for EndsAppOnPanic {
    fn drop(&mut self) {
        if std::thread::panicking() {
            std::process::abort();
        }
    }
}

fn capabilities() -> BackendCapabilities {
    // Leaving the pointer out needs Windows 10 2004. Asked of the system
    // instead of assumed, so the engine never offers what would be ignored.
    let can_hide_cursor = ApiInformation::IsPropertyPresent(
        h!("Windows.Graphics.Capture.GraphicsCaptureSession"),
        h!("IsCursorCaptureEnabled"),
    )
    .unwrap_or(false);
    BackendCapabilities {
        capture_supported: is_capture_supported(),
        can_hide_cursor,
        can_exclude_from_capture: true,
        needs_permission: false,
        can_forward_input: true,
        input_needs_permission: false,
    }
}

/// Counts of what the backend holds and has done, for tests and diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BackendStats {
    /// Capture sessions that exist now, running or ended but not yet stopped.
    pub live_sessions: usize,
    /// Capture sessions ever started. Windows keeps one small system handle
    /// for each, so this should stay close to the number of sources shown.
    pub sessions_started: u64,
    /// Overlay windows on loan to the engine now.
    pub live_surfaces: usize,
    /// Native windows ever created. Stays below the number of overlays ever
    /// made while the pool does its job.
    pub surfaces_built: u64,
    /// Windows waiting in the pool.
    pub pooled_surfaces: usize,
    /// Native windows destroyed, because the pool was full or the graphics
    /// device was lost.
    pub surfaces_destroyed: u64,
    /// Frames taken from capture sessions.
    pub frames_fetched: u64,
    /// Times a source was asked for a current frame because an overlay
    /// was owed one and none came.
    pub fresh_frames_asked: u64,
    /// Times a capture was started anew because its source did not answer
    /// that. Each costs a small system handle, like a session started.
    pub captures_restarted: u64,
    /// Frames of a monitor not handed on, because all that changed in them
    /// was an overlay showing its own last frame.
    pub frames_ignored: u64,
    /// Those of them that were found by comparing pictures, because the
    /// system did not say what had changed.
    pub echoes_found: u64,
    /// The first changed part of the last frame of a monitor that was
    /// handed on, where the system reports it. For tests.
    pub last_monitor_change: Option<[i32; 4]>,
    /// Frames drawn and handed to the compositor, over all overlays.
    pub frames_presented: u64,
    /// How often the graphics device was rebuilt.
    pub device_losses: u64,
    /// Memory of the graphics card in use, where the card reports it.
    pub video_memory_bytes: Option<u64>,
    /// Whether a graphics device exists. It is created with the first
    /// overlay or capture, not at start-up.
    pub has_device: bool,
}

/// One overlay window as the system has it, read back for tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfaceProbe {
    /// The window's handle value.
    pub native_window: u64,
    /// Where the window is, in desktop pixels.
    pub frame: Rect,
    /// Whether the window is shown.
    pub visible: bool,
    /// Whether the window stays above ordinary windows.
    pub always_on_top: bool,
    /// Whether mouse input falls through the window.
    pub click_through: bool,
    /// Whether the window is kept out of screen captures right now.
    pub excluded_from_capture: bool,
    /// The opacity the compositor shows the overlay with, 0 to 100.
    pub opacity_percent: u8,
    /// Whether the overlay is connected to a capture session.
    pub connected: bool,
    /// Frames presented since the window was handed out.
    pub frames_presented: u64,
    /// Scale of the monitor the window is on, in percent.
    pub scale_percent: u32,
    /// Where the overlay's shadow is, when it has one that is shown.
    pub shadow: Option<Rect>,
    /// Whether the shadow is right below the overlay in the stacking order.
    pub shadow_below: bool,
    /// Whether the shadow is kept out of screen captures right now.
    pub shadow_excluded_from_capture: bool,
    /// Whether the floating controls are shown.
    pub controls_shown: bool,
    /// Whether the user is moving or resizing the overlay right now.
    pub dragging: bool,
    /// Whether the overlay holds a copy of the picture it is frozen on.
    pub holds_still: bool,
    /// Whether the overlay is owed one frame although it is frozen.
    pub owed_picture: bool,
}

/// One frame an overlay presented, for benchmarks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Presentation {
    /// The overlay that presented.
    pub overlay: OverlayId,
    /// When the system composed the captured frame.
    pub source_time: QpcTime,
    /// When presenting it returned.
    pub presented_at: QpcTime,
}

impl Presentation {
    /// Time from the source producing the frame to it being presented.
    pub fn latency(&self) -> Duration {
        self.presented_at.saturating_since(self.source_time)
    }
}

/// A native overlay window with its swap chain.
#[derive(Debug)]
struct NativeSurface {
    // Declared before the window so the composition tree is released first.
    // `None` only after a lost device could not be replaced yet.
    swap: Option<OverlaySurface>,
    window: OverlayWindow,
    /// The overlay's shadow, while its style asks for one. Never pooled.
    shadow: Option<ShadowWindow>,
    /// The swap chain's ready signal has been taken and no frame was
    /// presented since, so the next present does not have to wait.
    owed: bool,
}

/// A frame an overlay has yet to draw.
#[derive(Debug)]
struct Pending {
    frame: Rc<Frame>,
    /// The overlay's pacer let the frame through; it only waits for the
    /// swap chain now.
    admitted: bool,
    /// When to ask the pacer again.
    retry_at: Duration,
    /// A picture the overlay showed before, drawn again because its size
    /// or look changed. Not a frame the source just produced.
    replay: bool,
}

/// What the floating controls were last painted for.
type ControlsKey = (ControlLayout, bool, Option<OverlayControl>);

#[derive(Debug)]
struct SurfaceState {
    // Declared first: a frame's buffer goes back before anything else.
    pending: Option<Pending>,
    native: NativeSurface,
    overlay: OverlayId,
    /// The description as far as it has been applied to the window.
    spec: SurfaceSpec,
    /// Where the window really is. Differs from the description's frame
    /// only while the user drags the overlay.
    placed: Rect,
    /// Frames reported with `SurfaceMoved` whose answer is still to come.
    reported: ReportedFrames,
    /// The move or resize the user is in the middle of.
    drag: Option<Drag>,
    /// The control the button went down on and has not come up from.
    pressed: Option<OverlayControl>,
    /// What the source knows of the pointer, in interactive mode.
    interaction: Interaction,
    /// The keys that were held with the last input the source was sent.
    given_keys: u64,
    /// The pointer is where a press would go to the source.
    on_source: bool,
    /// The pointer is on the window.
    hover: bool,
    /// The control under the pointer.
    hot: Option<OverlayControl>,
    /// What the controls on screen were painted for; `None` without any.
    controls_for: Option<ControlsKey>,
    /// While frozen: the overlay's own copy of the picture it is frozen on,
    /// to draw it again when the size or look changes.
    still: Option<Rc<Frame>>,
    /// The monitor scale the last frame was drawn for.
    drawn_scale: u32,
    /// The shadow could not be shown and the failure has been logged.
    shadow_failing: bool,
    session: Option<SessionId>,
    pacer: FramePacer,
    last_admitted: Option<Duration>,
    /// The swap chain said it can take a frame and has not been given one.
    ready: bool,
    frames_presented: u64,
    /// A draw failed and the failure has been logged.
    failing: bool,
    /// When the overlay last presented a frame.
    last_present: Option<Duration>,
    /// The overlay is owed one frame even while frozen: its picture went
    /// with a lost device and it would stay an empty window, or it has
    /// just been frozen and has no copy yet of the picture to stop on.
    blank: bool,
    /// Set while the frame owed is the one a freeze stops on: when to stop
    /// waiting for it. A frame that comes later is newer than the freeze.
    stop_by: Option<Duration>,
}

#[derive(Debug)]
struct SessionState {
    /// Dropped as soon as the session has ended.
    capture: Option<WgcSession>,
    target: SourceTarget,
    options: CaptureOptions,
    monitor: bool,
    demand: Option<RefreshRate>,
    source_size: Size,
    ended: Arc<AtomicU8>,
    /// For a window: its id and what it is called.
    window: Option<(u64, SharedTitle)>,
    /// When to make the source deliver a current frame, unless one arrived.
    fresh_due: Option<Duration>,
    /// It was asked already, and `fresh_due` is when to stop waiting for its
    /// answer and to start the capture anew.
    fresh_asked: bool,
    /// When the capture was last started anew for want of an answer.
    restarted_at: Option<Duration>,
    /// Renewing the frame pool failed and the failure has been logged.
    renew_failing: bool,
    /// For a monitor: its id and where its top left corner is on the desktop.
    origin: Option<(u64, (i32, i32))>,
    /// Until then every frame is handed on, see [`ACCEPT_ALL_FOR`].
    accept_all_until: Duration,
    /// For a monitor whose frames do not say what changed in them.
    echo: Option<EchoCheck>,
    /// The frames in the pool are from before the session was last without
    /// demand, and the source could not be asked for a current one yet.
    /// None of them is handed out; the loop keeps asking.
    stale: bool,
}

/// Finds the frames of a monitor that only an overlay's own present caused,
/// by their pixels.
#[derive(Debug, Default)]
struct EchoCheck {
    watch: EchoWatch,
    copy: Option<Frame>,
}

/// Everything the overlay thread owns.
pub(crate) struct Runtime {
    // Field order is drop order: frames and swap chains, then captures, then
    // the device they were made on.
    surfaces: BTreeMap<u32, SurfaceState>,
    sessions: BTreeMap<SessionId, SessionState>,
    pool: SurfacePool<NativeSurface>,
    /// Made with the first comparison, on the device in use.
    comparer: Option<FrameComparer>,
    /// Whether to go by what the system says has changed in a frame of a
    /// monitor. Otherwise frames are compared.
    trust_regions: bool,
    gpu: Option<GpuDevice>,
    events: EventSink,
    /// Gives input on interactive overlays to their sources.
    forwarder: Forwarder,
    frame_wake: Arc<WakeEvent>,
    /// Signalled by the system when it takes the graphics device away.
    /// Declared after `gpu`: the device that signals it is dropped first.
    removed: WakeEvent,
    timer: WakeTimer,
    armed_for: Option<Duration>,
    epoch: Instant,
    /// Running captures of whole monitors. While there is one, every overlay
    /// is kept out of captures, or it would show up in its own source.
    monitor_sessions: usize,
    next_surface: u32,
    stats: BackendStats,
    recorder: Option<Vec<Presentation>>,
    /// A device on a real GPU has been in use. If the device in use now is
    /// a software one, it is a stand-in after a loss.
    had_hardware: bool,
    /// When to look for the GPU again, while on a stand-in, and how long
    /// the wait before that look was.
    hardware_probe_due: Option<Duration>,
    hardware_probe_wait: Duration,
    /// When to act on a change of the monitors, see [`DESKTOP_SETTLE`].
    desktop_due: Option<Duration>,
    /// When to read the titles of the captured windows next. `None` is now.
    title_due: Option<Duration>,
    quit: bool,
}

impl std::fmt::Debug for Runtime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Runtime")
            .field("stats", &self.stats())
            .finish_non_exhaustive()
    }
}

impl Runtime {
    fn new(events: EventSink) -> crate::Result<Self> {
        Ok(Self {
            surfaces: BTreeMap::new(),
            sessions: BTreeMap::new(),
            pool: SurfacePool::default(),
            comparer: None,
            trust_regions: reports_changed_regions(),
            gpu: None,
            forwarder: Forwarder::new(events.clone(), || Box::new(WindowInput::new())),
            events,
            frame_wake: Arc::new(WakeEvent::new()?),
            removed: WakeEvent::new()?,
            timer: WakeTimer::new()?,
            armed_for: None,
            epoch: Instant::now(),
            monitor_sessions: 0,
            next_surface: 0,
            stats: BackendStats::default(),
            recorder: None,
            had_hardware: false,
            hardware_probe_due: None,
            hardware_probe_wait: HARDWARE_PROBE_FIRST,
            desktop_due: None,
            title_due: None,
            quit: false,
        })
    }

    fn now(&self) -> Duration {
        self.epoch.elapsed()
    }

    // ---- The loop -------------------------------------------------------

    fn run(mut self, queue: &Receiver<Job>, wake: &WakeEvent) {
        let mut handles: Vec<HANDLE> = Vec::with_capacity(MAX_WAIT_HANDLES);
        let mut waiting: Vec<u32> = Vec::new();
        while !self.quit {
            loop {
                match queue.try_recv() {
                    Ok(job) => job(&mut self),
                    Err(TryRecvError::Empty) => break,
                    // Every handle is gone without the backend saying so.
                    Err(TryRecvError::Disconnected) => self.quit = true,
                }
                if self.quit {
                    return;
                }
            }
            self.take_frames();
            let now = self.now();
            self.return_to_hardware(now);
            self.renew_stale_sources(now);
            self.follow_desktop(now);
            let title_due = self.follow_titles(now);
            waiting.clear();
            let next_due = self.draw_due(now, &mut waiting);
            let stop_due = self.give_up_freeze_frames(now);
            let next_due = [
                next_due,
                stop_due,
                self.next_fresh_due(),
                self.hardware_probe_due,
                self.desktop_due,
                title_due,
            ]
            .into_iter()
            .flatten()
            .min();
            self.arm_timer(next_due);

            handles.clear();
            handles.extend([
                wake.raw(),
                self.frame_wake.raw(),
                self.timer.raw(),
                self.removed.raw(),
            ]);
            let room = MAX_WAIT_HANDLES - FIXED_HANDLES;
            let crowded = waiting.len() > room;
            waiting.truncate(room);
            for key in &waiting {
                if let Some(swap) = self
                    .surfaces
                    .get(key)
                    .and_then(|state| state.native.swap.as_ref())
                {
                    handles.push(swap.ready_handle());
                }
            }
            let timeout = if crowded { CROWDED_POLL_MS } else { u32::MAX };
            // SAFETY: every handle is owned by this runtime or the caller
            // and stays open during the call; nothing else runs on this
            // thread meanwhile.
            let woken = unsafe {
                MsgWaitForMultipleObjectsEx(
                    Some(&handles),
                    timeout,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                )
            };
            if woken == WAIT_FAILED {
                // Cannot happen with live handles. Never spin if it does.
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            let index = woken.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
            if index == 2 {
                self.armed_for = None;
            } else if index == 3 {
                // A removed device may deliver no more frames, so nothing
                // else would ever notice. A signal left over from a device
                // that is already replaced is not acted on.
                if self.gpu.as_ref().is_some_and(GpuDevice::is_removed) {
                    self.device_lost();
                }
            } else if index == handles.len() {
                pump_messages();
                self.handle_pointer();
            } else if index >= FIXED_HANDLES
                && index < handles.len()
                && let Some(state) = waiting
                    .get(index - FIXED_HANDLES)
                    .and_then(|key| self.surfaces.get_mut(key))
            {
                // Being woken by the swap chain uses its signal up: it must
                // be given a frame without being asked again.
                state.ready = true;
            }
        }
    }

    fn arm_timer(&mut self, due: Option<Duration>) {
        let Some(due) = due else {
            // A timer left armed fires once and finds nothing to do.
            return;
        };
        if self.armed_for == Some(due) {
            return;
        }
        let delay = due.saturating_sub(self.now());
        if self.timer.arm(delay).is_ok() {
            self.armed_for = Some(due);
        }
    }

    /// Notes what the captured windows are called now, and returns when to
    /// do so again.
    fn follow_titles(&mut self, now: Duration) -> Option<Duration> {
        let mut windows = self
            .sessions
            .values()
            .filter(|session| session.capture.is_some())
            .filter_map(|session| Some((session.window.as_ref()?, session.demand.is_some())))
            .peekable();
        windows.peek()?;
        if let Some(due) = self.title_due.filter(|due| now < *due) {
            return Some(due);
        }
        let mut seen = false;
        for ((id, shared), shown) in windows {
            seen |= shown;
            let title = sources::window_title(sources::window_handle(*id));
            // A window that is just closing has none any more.
            if !title.is_empty() {
                *shared.lock().unwrap_or_else(PoisonError::into_inner) = Some(title.into());
            }
        }
        let wait = if seen {
            TITLE_INTERVAL
        } else {
            TITLE_INTERVAL_UNSEEN
        };
        self.title_due = Some(now + wait);
        self.title_due
    }

    fn next_fresh_due(&self) -> Option<Duration> {
        // A session nobody watches is still asked when an overlay is owed
        // a picture from it: one that was just frozen, on a source that
        // stands still and sends nothing by itself.
        self.sessions
            .iter()
            .filter(|(id, session)| session.demand.is_some() || has_blank(&self.surfaces, **id))
            .filter_map(|(_, session)| session.fresh_due)
            .min()
    }

    /// Fetches the newest frame of every session that has one and somebody
    /// to show it to, and hands it to the overlays connected to the session.
    fn take_frames(&mut self) {
        let now = self.now();
        let ids: Vec<SessionId> = self.sessions.keys().copied().collect();
        for id in ids {
            let Some(session) = self.sessions.get_mut(&id) else {
                continue;
            };
            let Some(capture) = session.capture.as_mut() else {
                continue;
            };
            if capture.is_source_lost() {
                self.end_session(id, SessionEndReason::SourceClosed);
                continue;
            }
            // Nobody wants frames: they stay in the pool, which is full
            // after two, and from then on the system copies nothing.
            let blank = has_blank(&self.surfaces, id);
            let wanted = session.demand.is_some() || blank;
            if !wanted || session.stale || !capture.take_arrived() {
                continue;
            }
            let frame = match capture.next_frame() {
                Ok(Some(frame)) if !frame.content_size.is_empty() => frame,
                Ok(_) => continue,
                Err(PlatformError::SourceLost) => {
                    self.end_session(id, SessionEndReason::SourceClosed);
                    continue;
                }
                Err(PlatformError::DeviceLost) => {
                    self.device_lost();
                    return;
                }
                Err(error) => {
                    tracing::warn!(%error, "a capture session failed");
                    self.end_session(id, SessionEndReason::Failed);
                    continue;
                }
            };
            self.stats.frames_fetched += 1;
            // An overlay on the monitor it shows makes the system compose
            // that monitor again with every frame it presents, and the
            // capture reports that as a new frame although the overlay is
            // not in it. Handing such a frame on would make the overlay
            // present again, and a still screen would be redrawn for ever.
            let changed = capture.take_changed();
            if let Some((_, origin)) = session.origin
                && session.echo.is_none()
                && now >= session.accept_all_until
                && only_own_presents(
                    changed.as_deref(),
                    origin,
                    session.source_size,
                    &self.surfaces,
                    now,
                )
            {
                self.stats.frames_ignored += 1;
                continue;
            }
            // Where the system does not say what changed, the pixels do.
            if let (Some(echo), Some(gpu)) = (session.echo.as_mut(), self.gpu.as_ref()) {
                let accept = blank || now < session.accept_all_until;
                match is_echo(echo, gpu, &mut self.comparer, &frame, accept, now) {
                    Ok(true) => {
                        self.stats.frames_ignored += 1;
                        self.stats.echoes_found += 1;
                        continue;
                    }
                    Ok(false) => {}
                    Err(PlatformError::DeviceLost) => {
                        self.device_lost();
                        return;
                    }
                    Err(error) => {
                        // Without the check the overlay draws more often
                        // than it has to, and is right all the same.
                        tracing::warn!(%error, "frames of a monitor cannot be compared");
                        session.echo = None;
                    }
                }
            }
            if session.monitor {
                self.stats.last_monitor_change =
                    changed.as_deref().and_then(|c| c.first().copied());
            }
            session.fresh_due = None;
            session.fresh_asked = false;
            let size = Size::new(frame.content_size.width, frame.content_size.height);
            if size != session.source_size {
                session.source_size = size;
                self.events
                    .send(BackendEvent::SourceResized { session: id, size });
            }
            let frame = Rc::new(frame);
            for state in self.surfaces.values_mut() {
                if state.session != Some(id)
                    || !state.spec.visible
                    || (state.spec.frozen && !state.blank)
                {
                    continue;
                }
                // A frame the pacer already let through keeps its turn: the
                // newer picture takes the place of the older one.
                let admitted = state.pending.as_ref().is_some_and(|old| old.admitted);
                state.pending = Some(Pending {
                    frame: Rc::clone(&frame),
                    admitted,
                    retry_at: Duration::ZERO,
                    replay: false,
                });
            }
        }
    }

    /// Lets overlays that were frozen stop waiting for the frame to stop on
    /// when it did not come in time: they stay on the picture they show,
    /// without a copy of it. Returns when the next one is to be looked at.
    fn give_up_freeze_frames(&mut self, now: Duration) -> Option<Duration> {
        let mut next: Option<Duration> = None;
        for state in self.surfaces.values_mut() {
            let Some(due) = state.stop_by else {
                continue;
            };
            let due = if due > now {
                due
            } else if state.pending.is_some() && state.spec.visible {
                // The frame is here and only waits for its turn to be drawn.
                now + FREEZE_FRAME_GRACE
            } else {
                state.stop_by = None;
                state.blank = false;
                state.pending = None;
                continue;
            };
            state.stop_by = Some(due);
            next = Some(next.map_or(due, |next| next.min(due)));
        }
        next
    }

    /// Makes sources deliver a current frame where one is owed and none came.
    fn renew_stale_sources(&mut self, now: Duration) {
        let mut lost = false;
        let mut unanswered = Vec::new();
        let Self {
            sessions,
            surfaces,
            stats,
            ..
        } = self;
        for (id, session) in sessions.iter_mut() {
            if session.fresh_due.is_none_or(|due| due > now) {
                continue;
            }
            session.fresh_due = None;
            let asked = std::mem::take(&mut session.fresh_asked);
            let Some(capture) = session.capture.as_mut() else {
                continue;
            };
            let blank = has_blank(surfaces, *id);
            if session.demand.is_none() && !blank {
                continue;
            }
            if asked {
                let again = session.restarted_at.map(|at| at + RESTART_PAUSE);
                match again.filter(|&again| again > now && !blank) {
                    Some(again) => {
                        session.fresh_due = Some(again);
                        session.fresh_asked = true;
                    }
                    None => unanswered.push(*id),
                }
                continue;
            }
            match capture.request_fresh_frame() {
                Ok(()) => {
                    stats.fresh_frames_asked += 1;
                    session.accept_all_until = now + ACCEPT_ALL_FOR;
                    session.renew_failing = false;
                    session.stale = false;
                    session.fresh_due = Some(now + fresh_frame_answer(session.demand));
                    session.fresh_asked = true;
                    forget_textures(surfaces, *id);
                }
                Err(PlatformError::DeviceLost) => {
                    lost = true;
                    break;
                }
                Err(error) => {
                    // The overlay still waits for its picture: ask again.
                    session.fresh_due = Some(now + FRESH_FRAME_RETRY);
                    if !session.renew_failing {
                        session.renew_failing = true;
                        tracing::warn!(%error, "a source could not be asked for a current frame");
                    }
                }
            }
        }
        for id in unanswered {
            lost = lost || !self.restart_capture(id, now);
        }
        if lost {
            self.device_lost();
        }
    }

    /// Starts the capture of a session anew, because its source stands still
    /// and did not send its picture when asked: a new capture always begins
    /// with one. The session stays the same for the engine. When the system
    /// refuses, the old capture stays. Returns `false` when the graphics
    /// device is gone.
    fn restart_capture(&mut self, id: SessionId, now: Duration) -> bool {
        let Some(session) = self.sessions.get(&id) else {
            return true;
        };
        // A minimized window has no picture to send. It sends one by itself
        // when it is shown again.
        if session.capture.is_none() || is_minimized(session.target) {
            return true;
        }
        let (target, options) = (capture_target(session.target), session.options);
        let Some(gpu) = self.gpu.as_ref() else {
            return true;
        };
        let started = WgcSession::start_waking(gpu, target, options, Arc::clone(&self.frame_wake));
        let capture = match started {
            Ok(capture) => capture,
            Err(PlatformError::DeviceLost) => return false,
            Err(error) => {
                tracing::debug!(%error, "a capture could not be started anew");
                if let Some(session) = self.sessions.get_mut(&id) {
                    session.fresh_due = Some(now + FRESH_FRAME_RETRY);
                }
                return true;
            }
        };
        self.stats.captures_restarted += 1;
        // Frames of the old capture go before it does. What the new one
        // sends takes their place.
        for state in self.surfaces.values_mut() {
            if state.session == Some(id) && state.pending.as_ref().is_some_and(|p| !p.replay) {
                state.pending = None;
            }
        }
        forget_textures(&mut self.surfaces, id);
        if let Some(session) = self.sessions.get_mut(&id) {
            capture.set_min_update_interval(update_interval(session.demand));
            session.capture = Some(capture);
            session.accept_all_until = now + ACCEPT_ALL_FOR;
            session.restarted_at = Some(now);
        }
        true
    }

    /// Draws every held frame whose overlay is due and whose swap chain is
    /// free. Fills `waiting` with the overlays that only wait for their swap
    /// chain, and returns when the earliest of the others is due.
    fn draw_due(&mut self, now: Duration, waiting: &mut Vec<u32>) -> Option<Duration> {
        let mut next_due: Option<Duration> = None;
        let mut lost = false;
        let Self {
            surfaces,
            gpu,
            stats,
            recorder,
            ..
        } = self;
        for (key, state) in surfaces.iter_mut() {
            let Some(pending) = state.pending.as_mut() else {
                continue;
            };
            if !pending.admitted {
                if now >= pending.retry_at && state.pacer.admit(now) {
                    pending.admitted = true;
                    state.last_admitted = Some(now);
                } else {
                    if now >= pending.retry_at {
                        // The pacer does not say when the frame is due. One
                        // interval after the last frame it let through is
                        // right unless it is keeping an older rhythm, and
                        // then a short second look is.
                        let interval = state.pacer.interval();
                        let due = state.last_admitted.map_or(now, |last| last + interval);
                        pending.retry_at = due.max(now + Duration::from_millis(1));
                    }
                    next_due = Some(next_due.map_or(pending.retry_at, |d| d.min(pending.retry_at)));
                    continue;
                }
            }
            let Some(gpu) = gpu.as_ref() else {
                state.pending = None;
                continue;
            };
            let Some(swap) = state.native.swap.as_mut() else {
                state.pending = None;
                if !state.failing {
                    state.failing = true;
                    tracing::warn!("an overlay has no swap chain to draw a frame into");
                }
                continue;
            };
            if !state.ready && !swap.take_ready() {
                waiting.push(*key);
                continue;
            }
            state.ready = true;
            let Some(pending) = state.pending.take() else {
                continue;
            };
            let look = DrawLook {
                view: state.spec.view,
                style: state.spec.style,
                scale_percent: scale_of(&state.native.window),
            };
            let drawn = state
                .native
                .window
                .client_size()
                .and_then(|size| swap.resize(gpu, size))
                .and_then(|()| {
                    swap.draw(gpu, &pending.frame, state.spec.crop.map(source_crop), &look)
                })
                .and_then(|drawn| {
                    if drawn {
                        swap.present()?;
                    }
                    Ok(drawn)
                });
            match drawn {
                Ok(true) => {
                    state.ready = false;
                    state.failing = false;
                    state.blank = false;
                    state.stop_by = None;
                    state.last_present = Some(now);
                    state.frames_presented += 1;
                    state.drawn_scale = look.scale_percent;
                    stats.frames_presented += 1;
                    // An overlay that got its picture while frozen (after a
                    // lost device) keeps a copy like any frozen one.
                    if state.spec.frozen && state.still.is_none() && !pending.replay {
                        state.still = copy_frame(gpu, &pending.frame).ok().map(Rc::new);
                    }
                    if let Some(recorder) = recorder
                        && !pending.replay
                    {
                        recorder.push(Presentation {
                            overlay: state.overlay,
                            source_time: pending.frame.timestamp,
                            presented_at: QpcTime::now(),
                        });
                    }
                }
                // Nothing was presented, so the swap chain is still owed a frame.
                Ok(false) => {}
                Err(PlatformError::DeviceLost) => {
                    lost = true;
                    break;
                }
                Err(error) => {
                    if !state.failing {
                        state.failing = true;
                        tracing::warn!(%error, "an overlay could not draw a frame");
                    }
                }
            }
        }
        if lost {
            self.device_lost();
            waiting.clear();
            return None;
        }
        next_due
    }

    // ---- Sessions -------------------------------------------------------

    fn gpu(&mut self) -> Result<&GpuDevice, BackendError> {
        if self.gpu.is_none() {
            let gpu = GpuDevice::new(AdapterPreference::Auto).map_err(backend_error)?;
            self.install_device(gpu);
        }
        self.gpu
            .as_ref()
            .ok_or_else(|| BackendError::Failed("no graphics device".into()))
    }

    pub(crate) fn list_sources(&self) -> SourceList {
        sources::list()
    }

    pub(crate) fn source_info(&self, target: SourceTarget) -> Result<SourceInfo, BackendError> {
        match target {
            SourceTarget::Monitor { id } => sources::monitor_info(id).map(SourceInfo::Monitor),
            SourceTarget::Window { id } => sources::window_info(id).map(SourceInfo::Window),
        }
        .ok_or(BackendError::SourceNotFound)
    }

    /// Starts a capture.
    pub(crate) fn start_session(
        &mut self,
        id: SessionId,
        key: &SessionKey,
        tuning: &SessionTuning,
    ) -> Result<StartedSession, BackendError> {
        if !is_capture_supported() {
            return Err(BackendError::Unsupported);
        }
        // Whether the source exists is asked first, so that a failure to
        // capture one that does can be told apart: the system refused it.
        self.source_info(key.target)?;
        let target = capture_target(key.target);
        let monitor = matches!(key.target, SourceTarget::Monitor { .. });
        // Before the capture can see a single frame.
        if monitor {
            self.monitor_sessions += 1;
            if let Err(error) = self.apply_exclusion() {
                self.monitor_sessions -= 1;
                let _ = self.apply_exclusion();
                return Err(error);
            }
        }
        let options = CaptureOptions {
            cursor: key.show_cursor,
            border: false,
        };
        let frame_wake = Arc::clone(&self.frame_wake);
        let started = self.gpu().and_then(|gpu| {
            match WgcSession::start_waking(gpu, target, options, frame_wake) {
                Ok(capture) => Ok(capture),
                // The source was there a moment ago.
                Err(PlatformError::SourceLost) => Err(BackendError::SourceRefused),
                Err(error) => Err(backend_error(error)),
            }
        });
        let capture = match started {
            Ok(capture) => capture,
            Err(error) => {
                if monitor {
                    self.monitor_sessions -= 1;
                    let _ = self.apply_exclusion();
                }
                if error == BackendError::DeviceLost {
                    self.device_lost();
                }
                return Err(error);
            }
        };
        self.stats.sessions_started += 1;
        let origin = match key.target {
            SourceTarget::Monitor { id } => {
                sources::monitor_info(id).map(|monitor| (id, (monitor.bounds.x, monitor.bounds.y)))
            }
            SourceTarget::Window { .. } => None,
        };
        let accept_all_until = self.now() + ACCEPT_ALL_FOR;
        capture.set_min_update_interval(update_interval(tuning.demand));
        let size = capture.source_size();
        let size = Size::new(size.width, size.height);
        let ended = Arc::new(AtomicU8::new(RUNNING));
        let title = SharedTitle::default();
        let window = match key.target {
            SourceTarget::Window { id } => Some((id, Arc::clone(&title))),
            SourceTarget::Monitor { .. } => None,
        };
        self.title_due = None;
        self.sessions.insert(
            id,
            SessionState {
                capture: Some(capture),
                target: key.target,
                options,
                monitor,
                demand: tuning.demand,
                source_size: size,
                ended: Arc::clone(&ended),
                window,
                fresh_due: None,
                fresh_asked: false,
                restarted_at: None,
                renew_failing: false,
                origin,
                accept_all_until,
                echo: (monitor && !self.trust_regions).then(EchoCheck::default),
                stale: false,
            },
        );
        Ok(StartedSession {
            source_size: size,
            ended,
            title,
        })
    }

    pub(crate) fn stop_session(&mut self, id: SessionId) {
        self.close_capture(id);
        self.sessions.remove(&id);
        for state in self.surfaces.values_mut() {
            if state.session == Some(id) {
                state.session = None;
            }
        }
    }

    pub(crate) fn tune(
        &mut self,
        id: SessionId,
        tuning: &SessionTuning,
    ) -> Result<(), BackendError> {
        let now = self.now();
        let Some(session) = self.sessions.get_mut(&id) else {
            return Ok(());
        };
        let resumed = session.demand.is_none() && tuning.demand.is_some();
        session.demand = tuning.demand;
        let Some(capture) = session.capture.as_mut() else {
            return Ok(());
        };
        if tuning.demand.is_some() {
            capture.set_min_update_interval(update_interval(tuning.demand));
        } else if let Some(echo) = session.echo.as_mut() {
            // Nobody looks: no need to hold a picture of the whole monitor.
            *echo = EchoCheck::default();
        }
        if resumed {
            self.title_due = None;
            // What waited in the pool is as old as the moment the last
            // overlay stopped looking. The source must send what it shows now.
            match capture.request_fresh_frame() {
                Ok(()) => {
                    session.accept_all_until = now + ACCEPT_ALL_FOR;
                    session.fresh_due = Some(now + fresh_frame_answer(session.demand));
                    session.fresh_asked = true;
                    session.renew_failing = false;
                    session.stale = false;
                    forget_textures(&mut self.surfaces, id);
                }
                Err(PlatformError::DeviceLost) => {
                    self.device_lost();
                    return Err(BackendError::DeviceLost);
                }
                Err(error) => {
                    // The old frames are held back and the loop asks again.
                    session.stale = true;
                    session.fresh_asked = false;
                    session.fresh_due = Some(now + FRESH_FRAME_RETRY);
                    return Err(backend_error(error));
                }
            }
        }
        Ok(())
    }

    /// Stops the native capture of a session and takes back every frame it
    /// lent out. The session's record stays until the engine stops it.
    fn close_capture(&mut self, id: SessionId) {
        for state in self.surfaces.values_mut() {
            if state.session == Some(id) {
                state.pending = None;
            }
        }
        // The capture's textures go with it, also where an overlay still
        // remembers them.
        forget_textures(&mut self.surfaces, id);
        let Some(session) = self.sessions.get_mut(&id) else {
            return;
        };
        session.echo = None;
        if session.capture.take().is_some() && session.monitor {
            self.monitor_sessions = self.monitor_sessions.saturating_sub(1);
            if let Err(error) = self.apply_exclusion() {
                tracing::warn!(%error, "could not show the overlays to other captures again");
            }
        }
    }

    /// Records that a session stopped by itself and tells the engine, once.
    fn end_session(&mut self, id: SessionId, reason: SessionEndReason) {
        let Some(session) = self.sessions.get(&id) else {
            return;
        };
        if session
            .ended
            .compare_exchange(RUNNING, encode(reason), Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        self.close_capture(id);
        self.events.send(BackendEvent::SessionEnded {
            session: id,
            reason,
        });
    }

    /// Sees to it that the source sends its present picture soon, unless a
    /// frame comes by itself. `empty`: an overlay has nothing to show yet.
    fn want_fresh_frame(&mut self, session: Option<SessionId>, empty: bool) {
        let now = self.now();
        let due = now + FRESH_FRAME_WAIT;
        if let Some(session) = session.and_then(|id| self.sessions.get_mut(&id))
            && session.capture.is_some()
        {
            if empty {
                // Not held up by a pause that is meant for overlays which
                // have a picture, only not the newest.
                session.restarted_at = None;
                // A source that was asked keeps its full time to answer: one
                // that is only slow must not be started anew.
                let latest = if session.fresh_asked {
                    now + fresh_frame_answer(session.demand)
                } else {
                    due
                };
                session.fresh_due = session.fresh_due.map(|earlier| earlier.min(latest));
            }
            session.fresh_due.get_or_insert(due);
        }
    }

    // ---- Surfaces -------------------------------------------------------

    /// Whether an overlay with this description is kept out of captures now.
    fn excluded(&self, spec: &SurfaceSpec) -> bool {
        spec.exclude_from_capture || self.monitor_sessions > 0
    }

    /// Brings every overlay window in line with [`Runtime::excluded`].
    fn apply_exclusion(&self) -> Result<(), BackendError> {
        for state in self.surfaces.values() {
            let excluded = self.excluded(&state.spec);
            if state.native.window.is_excluded_from_capture() != excluded {
                state
                    .native
                    .window
                    .set_excluded_from_capture(excluded)
                    .map_err(backend_error)?;
            }
            if let Some(shadow) = state.native.shadow.as_ref()
                && shadow.is_excluded_from_capture() != excluded
            {
                shadow
                    .set_excluded_from_capture(excluded)
                    .map_err(backend_error)?;
            }
        }
        Ok(())
    }

    pub(crate) fn create_surface(
        &mut self,
        overlay: OverlayId,
        spec: &SurfaceSpec,
    ) -> Result<u32, BackendError> {
        let rect = window_rect(spec.frame);
        let excluded = self.excluded(spec);
        self.gpu()?;
        let pooled = self.pool.take();
        let Some(gpu) = self.gpu.as_ref() else {
            return Err(BackendError::Failed("no graphics device".into()));
        };
        let reused = pooled.and_then(|mut native| {
            // Anything that goes wrong with a used window is answered with
            // a new one.
            let swap = native.swap.as_mut()?;
            // Clearing presents, and each present must follow one ready
            // signal of the swap chain, or the overlay's first frame would
            // find a signal too many and wait inside `Present`. The signal
            // is missing only when the window was released within a refresh
            // of its last frame; then it is waited for here, once.
            if !native.owed && !swap.wait_until_ready(REUSE_WAIT) {
                return None;
            }
            native.window.set_rect(rect).ok()?;
            let size = native.window.client_size().ok()?;
            swap.resize(gpu, size).ok()?;
            swap.stretch_to(size).ok()?;
            // Nothing of the overlay that had the window before.
            swap.clear(gpu).ok()?;
            native.owed = false;
            Some(native)
        });
        let native = match reused {
            Some(native) => native,
            None => {
                let built = OverlayWindow::new(rect).and_then(|window| {
                    let size = window.client_size()?;
                    let swap = OverlaySurface::new(gpu, window.hwnd(), size)?;
                    Ok(NativeSurface {
                        swap: Some(swap),
                        window,
                        shadow: None,
                        owed: false,
                    })
                });
                match built {
                    Ok(native) => {
                        self.stats.surfaces_built += 1;
                        native
                    }
                    Err(PlatformError::DeviceLost) => {
                        self.device_lost();
                        return Err(BackendError::DeviceLost);
                    }
                    Err(error) => return Err(backend_error(error)),
                }
            }
        };

        let mut native = native;
        let dressed = (|| -> crate::Result<()> {
            native.window.set_always_on_top(spec.always_on_top)?;
            native.window.set_click_through(spec.click_through)?;
            native.window.set_excluded_from_capture(excluded)?;
            if let Some(swap) = native.swap.as_mut() {
                swap.set_opacity(opacity(spec.opacity_percent))?;
            }
            Ok(())
        })();
        if let Err(error) = dressed {
            self.stats.surfaces_destroyed += 1;
            return Err(backend_error(error));
        }
        if spec.visible {
            native.window.show();
        }
        self.next_surface += 1;
        let key = self.next_surface;
        self.surfaces.insert(
            key,
            SurfaceState {
                pending: None,
                native,
                overlay,
                spec: *spec,
                placed: spec.frame,
                reported: ReportedFrames::default(),
                drag: None,
                pressed: None,
                interaction: Interaction::default(),
                given_keys: 0,
                on_source: false,
                hover: false,
                hot: None,
                controls_for: None,
                still: None,
                drawn_scale: 0,
                shadow_failing: false,
                session: None,
                pacer: FramePacer::new(spec.refresh_rate),
                last_admitted: None,
                ready: false,
                frames_presented: 0,
                failing: false,
                last_present: None,
                blank: false,
                stop_by: None,
            },
        );
        if let Some(state) = self.surfaces.get_mut(&key) {
            sync_shadow(state, excluded);
        }
        Ok(key)
    }

    pub(crate) fn release_surface(&mut self, key: u32) {
        self.interrupt(key);
        let Some(state) = self.surfaces.remove(&key) else {
            return;
        };
        let SurfaceState {
            pending,
            mut native,
            overlay,
            ready,
            ..
        } = state;
        drop(pending);
        self.forwarder.forget(overlay);
        native.owed = ready;
        // Nothing of the overlay that had the window stays with it: not the
        // pointer, not its controls, not its shadow. Corners, border and
        // background are part of each drawn frame, and the frame goes below.
        native.window.release_pointer();
        native.shadow = None;
        if let Some(swap) = native.swap.as_mut() {
            swap.hide_controls();
        }
        native.window.hide();
        // An idle window keeps no overlay-sized buffers and nothing of the
        // source it showed. A window whose buffers cannot be shrunk is not
        // worth keeping.
        let shrunk = match (native.swap.as_mut(), self.gpu.as_ref()) {
            (Some(swap), Some(gpu)) => {
                swap.forget_source_textures();
                swap.resize(gpu, PixelSize::new(POOLED_SIDE, POOLED_SIDE))
                    .is_ok()
            }
            _ => false,
        };
        if !shrunk || self.pool.put(native).is_some() {
            self.stats.surfaces_destroyed += 1;
        }
    }

    pub(crate) fn apply(&mut self, key: u32, spec: &SurfaceSpec) -> Result<(), BackendError> {
        let state = self.surfaces.get(&key).ok_or_else(released)?;
        let old = state.spec;
        let excluded = self.excluded(spec);
        let state = self.surfaces.get_mut(&key).ok_or_else(released)?;
        // The engine answers every report of a move with the reported frame.
        // By then the user may have put the overlay elsewhere or hold it
        // again: an answer moves nothing.
        let answer = state.reported.answers(spec.frame);
        let moved = spec.frame != old.frame && !answer;
        if moved {
            // The description wins over a press that goes through to the
            // source: seen from the new place, the pointer would jump.
            self.interrupt(key);
        }
        let state = self.surfaces.get_mut(&key).ok_or_else(released)?;
        let window = &state.native.window;
        let mut wants_frame = false;

        // Each field is recorded as soon as the window has it, so that after
        // a failure the next description is compared with what is really there.
        if moved {
            // A frame from elsewhere; what is still on its way answers
            // reports that no longer count.
            state.reported.clear();
            // The description wins over the user's hand.
            if state.drag.take().is_some() {
                window.release_pointer();
            }
            let resized = spec.frame.size() != state.placed.size();
            window
                .set_rect(window_rect(spec.frame))
                .map_err(backend_error)?;
            state.spec.frame = spec.frame;
            state.placed = spec.frame;
            if resized {
                // The picture on screen is stretched until a frame is drawn
                // at the new size.
                if let (Some(swap), Ok(size)) = (state.native.swap.as_mut(), window.client_size()) {
                    swap.stretch_to(size).map_err(backend_error)?;
                }
                wants_frame = true;
            }
        }
        if spec.crop != old.crop {
            state.spec.crop = spec.crop;
            wants_frame = true;
        }
        if spec.style != old.style || spec.view != old.view {
            // Both are part of every drawn frame.
            state.spec.style = spec.style;
            state.spec.view = spec.view;
            wants_frame = true;
        }
        if spec.opacity_percent != old.opacity_percent {
            if let Some(swap) = state.native.swap.as_mut() {
                swap.set_opacity(opacity(spec.opacity_percent))
                    .map_err(backend_error)?;
            }
            state.spec.opacity_percent = spec.opacity_percent;
        }
        if spec.click_through != old.click_through {
            window
                .set_click_through(spec.click_through)
                .map_err(backend_error)?;
            state.spec.click_through = spec.click_through;
        }
        if spec.always_on_top != old.always_on_top {
            window
                .set_always_on_top(spec.always_on_top)
                .map_err(backend_error)?;
            state.spec.always_on_top = spec.always_on_top;
        }
        if spec.exclude_from_capture != old.exclude_from_capture {
            if window.is_excluded_from_capture() != excluded {
                window
                    .set_excluded_from_capture(excluded)
                    .map_err(backend_error)?;
            }
            state.spec.exclude_from_capture = spec.exclude_from_capture;
        }
        if spec.refresh_rate != old.refresh_rate {
            state.pacer.set_rate(spec.refresh_rate);
            state.spec.refresh_rate = spec.refresh_rate;
        }
        if spec.frozen != old.frozen {
            state.spec.frozen = spec.frozen;
            if spec.frozen {
                // The overlay stops on the source as it is now: it takes
                // one more frame and keeps a copy of it, so it can draw the
                // picture again at another size or with another look after
                // the source has taken its buffer back. A source that
                // stands still sends none; `give_up_freeze_frames` then
                // leaves the overlay on the picture it shows.
                // An overlay that is not on screen or has no source keeps
                // what it had: there is no "now" to stop on, and a frame
                // taken when it comes back would be newer than the freeze.
                state.still = None;
                if old.visible && spec.visible && state.session.is_some() {
                    // One that shows nothing yet goes on waiting for its
                    // first picture instead.
                    if !state.blank {
                        state.stop_by = Some(self.epoch.elapsed() + FREEZE_FRAME_WAIT);
                    }
                    state.blank = true;
                }
            } else {
                state.still = None;
                if state.stop_by.take().is_some() {
                    state.blank = false;
                }
                state.pacer.reset();
            }
            wants_frame = true;
        }
        if spec.visible != old.visible {
            state.spec.visible = spec.visible;
            if spec.visible {
                window.show();
                state.pacer.reset();
                wants_frame = true;
            } else {
                window.hide();
                state.pending = None;
            }
        }
        // Anything a later version of the description adds is at least recorded.
        state.spec = *spec;
        if answer {
            // An answer may be older than the user's last move. The frame
            // on record stays the last one reported, which the engine
            // will name once it has caught up.
            state.spec.frame = old.frame;
        }
        let forwards = forwards_input(&state.spec);
        let refusal_changed = spec.input_refused != old.input_refused;
        if spec.click_through || !spec.visible {
            // The pointer no longer reaches the window, and nothing says so.
            state.hover = false;
            state.hot = None;
            let pressed = state.pressed.take().is_some();
            let drag = state.drag.take();
            if pressed || drag.is_some() {
                state.native.window.release_pointer();
            }
            // A drag that ends this way ends where the window is, like one
            // the user lets go of: the engine learns the new frame.
            if drag.is_some() && state.placed != state.spec.frame {
                state.spec.frame = state.placed;
                state.reported.report(state.placed);
                self.events.send(BackendEvent::SurfaceMoved {
                    overlay: state.overlay,
                    frame: state.placed,
                });
                wants_frame = true;
            }
        }
        sync_shadow(state, excluded);
        sync_controls(state, self.gpu.as_ref());
        if refusal_changed && state.on_source && forwards {
            // The pointer may rest where it is; its shape tells at once.
            show_forwarding_cursor(spec.input_refused);
        }
        let overlay = state.overlay;
        if !forwards {
            self.interrupt(key);
            if old.interactive && !spec.interactive {
                self.forwarder.forget(overlay);
            } else if forwards_input(&old) {
                self.forwarder.withdraw(overlay);
            }
        }

        if wants_frame {
            self.refresh_picture(key);
        }
        Ok(())
    }

    /// Has the overlay draw its picture again, because its size or look
    /// changed: a frozen overlay from the copy it keeps, any other from a
    /// current frame of its source, which a source that stands still does
    /// not send by itself.
    fn refresh_picture(&mut self, key: u32) {
        let Some(state) = self.surfaces.get_mut(&key) else {
            return;
        };
        if !state.spec.visible {
            return;
        }
        if state.spec.frozen && !state.blank {
            if let Some(still) = state.still.as_ref() {
                state.pending = Some(Pending {
                    frame: Rc::clone(still),
                    admitted: true,
                    retry_at: Duration::ZERO,
                    replay: true,
                });
            }
            // Without a copy (the source stood still when the overlay
            // froze) it stays as it is: a frame taken now could be newer
            // than the freeze.
            return;
        }
        let (session, empty) = (state.session, state.blank);
        self.want_fresh_frame(session, empty);
    }

    /// Puts the windows back where they belong some time after the monitors
    /// changed or the computer woke up, and tells the engine.
    fn follow_desktop(&mut self, now: Duration) {
        if take_desktop_change() {
            self.desktop_due = Some(now + DESKTOP_SETTLE);
        }
        if self.desktop_due.is_none_or(|due| now < due) {
            return;
        }
        self.desktop_due = None;
        for session in self.sessions.values_mut() {
            if let Some((id, origin)) = &mut session.origin
                && let Some(monitor) = sources::monitor_info(*id)
            {
                *origin = (monitor.bounds.x, monitor.bounds.y);
            }
        }
        let keys: Vec<u32> = self.surfaces.keys().copied().collect();
        for key in keys {
            let Some(state) = self.surfaces.get(&key) else {
                continue;
            };
            if state.drag.is_some() {
                continue;
            }
            let excluded = self.excluded(&state.spec);
            let Some(state) = self.surfaces.get_mut(&key) else {
                continue;
            };
            let wanted = window_rect(state.placed);
            let window = &state.native.window;
            if window.rect().is_ok_and(|real| real != wanted)
                && let Err(error) = window.set_rect(wanted)
            {
                tracing::warn!(%error, "could not put an overlay back after the monitors changed");
            }
            // The place may have another scale now.
            let rescaled = scale_of(window) != state.drawn_scale;
            sync_shadow(state, excluded);
            sync_controls(state, self.gpu.as_ref());
            if rescaled {
                self.refresh_picture(key);
            }
        }
        self.events.send(BackendEvent::DesktopChanged);
    }

    /// The monitors have just changed: where the windows are now is the
    /// system's doing, and they are about to be put back.
    fn desktop_is_settling(&self) -> bool {
        self.desktop_due.is_some() || desktop_change_waits()
    }

    // ---- The user's hands -----------------------------------------------

    /// Acts on what the pointer did on the overlay windows.
    fn handle_pointer(&mut self) {
        // The monitors are read at most once for everything that is queued.
        let mut layout: Option<DesktopLayout> = None;
        loop {
            // Letting go of the pointer below makes the system say so at
            // once, which queues another event: look again until none is left.
            let events = take_pointer_events();
            if events.is_empty() {
                break;
            }
            let mut pressed = Vec::new();
            for event in events {
                if let (PointerAction::Down { button, .. }, true) =
                    (event.action, event.held.by_hand)
                {
                    pressed.push((event.window, button));
                }
                self.pointer_event(event, &mut layout);
            }
            for (window, button) in pressed {
                self.end_missed_press(window, button);
            }
        }
    }

    fn surface_with(&self, window: isize) -> Option<u32> {
        self.surfaces
            .iter()
            .find(|(_, state)| state.native.window.raw_handle() == window)
            .map(|(key, _)| *key)
    }

    /// Ends a press whose release went to another window, because this
    /// thread was too busy to capture the pointer in time.
    fn end_missed_press(&mut self, window: isize, button: PointerButton) {
        let Some(key) = self.surface_with(window) else {
            return;
        };
        let is_held = self
            .surfaces
            .get(&key)
            .is_some_and(|state| state.interaction.held().contains(&button));
        if is_held && is_released_elsewhere(button) {
            self.interrupt(key);
        }
    }

    fn pointer_event(&mut self, event: PointerEvent, layout: &mut Option<DesktopLayout>) {
        let Some(key) = self.surface_with(event.window) else {
            return;
        };
        let held = event.held;
        match event.action {
            PointerAction::Down { button, clicks } => {
                if !self.forward_press(key, event.at, held, button, clicks)
                    && button == PointerButton::Left
                {
                    self.pointer_down(key, event.at, layout);
                }
            }
            PointerAction::Move => {
                if !self.forward_held_move(key, event.at, held) {
                    self.pointer_move(key, event.at, held, layout);
                }
            }
            PointerAction::Up { button } => {
                if !self.forward_release(key, event.at, held, button)
                    && button == PointerButton::Left
                {
                    self.pointer_up(key, Some(event.at));
                }
            }
            PointerAction::Wheel { x, y } => self.forward_wheel(key, event.at, held, x, y),
            PointerAction::CaptureLost => {
                // Said late, about an earlier press: the window took the
                // pointer again for one that came right behind it.
                if self
                    .surfaces
                    .get(&key)
                    .is_some_and(|state| state.native.window.has_captured_pointer())
                {
                    return;
                }
                if self
                    .surfaces
                    .get(&key)
                    .is_some_and(|state| state.interaction.is_holding())
                {
                    self.interrupt(key);
                }
                self.pointer_up(key, None);
            }
            PointerAction::Leave => {
                self.pointer_left(key);
                let gpu = self.gpu.as_ref();
                if let Some(state) = self.surfaces.get_mut(&key) {
                    state.hover = false;
                    state.hot = None;
                    sync_controls(state, gpu);
                }
            }
        }
    }

    // ---- Interactive mode -----------------------------------------------

    /// What an overlay forwards to and which source pixel is where, while
    /// it is interactive and shows a running source.
    fn source_of(&self, key: u32, held: HeldKeys) -> Option<(InputTarget, SourceMap)> {
        let state = self.surfaces.get(&key)?;
        // While the monitors change, the window is not where it belongs and a
        // click would not be for what the user aimed at.
        if !forwards_input(&state.spec) || self.desktop_is_settling() {
            return None;
        }
        let session = self.sessions.get(&state.session?)?;
        session.capture.as_ref()?;
        let source_size = state.interaction.source_size(session.source_size);
        let map = SourceMap::new(
            source_size,
            state.spec.crop,
            state.placed.size(),
            &state.spec.view,
            &state.spec.style,
            scale_of(&state.native.window),
        )?;
        let target = InputTarget {
            overlay: state.overlay,
            source: session.target,
            source_size,
            keys: keys_in(held.named),
            window: None,
            drift: map.drift(),
        };
        Some((target, map))
    }

    /// Takes over where the window of an interactive overlay really is, so
    /// that a click never lands beside what the user sees. For any other
    /// overlay that is part of moving it.
    fn settle_interactive(&mut self, key: u32) {
        if self.desktop_is_settling() {
            return;
        }
        let Some(state) = self.surfaces.get_mut(&key) else {
            return;
        };
        if !forwards_input(&state.spec) || state.drag.is_some() {
            return;
        }
        if settle_place(state, &self.events) {
            let excluded = self
                .surfaces
                .get(&key)
                .is_some_and(|state| self.excluded(&state.spec));
            if let Some(state) = self.surfaces.get_mut(&key) {
                sync_shadow(state, excluded);
            }
            self.refresh_picture(key);
        }
    }

    /// Whether what the pointer does at `at` is for the source: on the
    /// picture, but not on the resize band or the controls, and not while
    /// Alt asks for the overlay itself.
    fn is_for_source(&self, key: u32, map: &SourceMap, at: Point, held: HeldKeys) -> bool {
        let Some(state) = self.surfaces.get(&key) else {
            return false;
        };
        if state.interaction.is_holding() {
            return true;
        }
        if state.drag.is_some() || state.pressed.is_some() || held.alt {
            return false;
        }
        let local = local_point(state.placed, at);
        let scale = scale_of(&state.native.window);
        let on_bar =
            controls_layout(state, scale).is_some_and(|controls| controls.is_on_bar(local));
        let band = scaled(GRIP_WIDTH, scale);
        !on_bar
            && grip_at(state.placed.size(), local.x, local.y, band) == Grip::Move
            && state.interaction.takes(map, local)
    }

    /// Gives a press to the source. Returns whether it was for the source;
    /// otherwise it is the overlay's.
    fn forward_press(
        &mut self,
        key: u32,
        at: Point,
        held: HeldKeys,
        button: PointerButton,
        clicks: u8,
    ) -> bool {
        self.settle_interactive(key);
        // A release that got lost comes first: until then the source counts
        // in the size it had at the earlier press.
        let is_held = |state: &SurfaceState| state.interaction.held().contains(&button);
        if self.surfaces.get(&key).is_some_and(is_held) {
            self.forward_release(key, at, held, button);
        }
        let Some((mut target, map)) = self.source_of(key, held) else {
            // The source went away while a button was held.
            self.interrupt(key);
            return false;
        };
        if !self.is_for_source(key, &map, at, held) {
            return false;
        }
        let Some(state) = self.surfaces.get_mut(&key) else {
            return false;
        };
        let local = local_point(state.placed, at);
        if !state.interaction.is_holding() {
            target.window = window_hit(&target, map.nearest_source_point(local));
        }
        let inputs = state.interaction.pressed(&map, local, button, clicks);
        // The rest of the press comes to this window wherever the pointer is.
        state.native.window.capture_pointer();
        self.forward(target, inputs);
        true
    }

    /// Gives a move during a press to the source. Returns whether there is
    /// such a press.
    fn forward_held_move(&mut self, key: u32, at: Point, held: HeldKeys) -> bool {
        let Some(state) = self.surfaces.get(&key) else {
            return false;
        };
        if !state.interaction.is_holding() {
            return false;
        }
        // The release went to another window.
        let mut buttons = state.interaction.held().iter();
        if buttons.any(|button| !holds(held.named, *button)) {
            self.interrupt(key);
            return false;
        }
        let Some((target, map)) = self.source_of(key, held) else {
            self.interrupt(key);
            return false;
        };
        let Some(state) = self.surfaces.get_mut(&key) else {
            return false;
        };
        let local = local_point(state.placed, at);
        let input = state.interaction.moved(&map, local);
        self.forward(target, input);
        true
    }

    /// Gives a release to the source. Returns whether its press was the
    /// source's.
    fn forward_release(
        &mut self,
        key: u32,
        at: Point,
        held: HeldKeys,
        button: PointerButton,
    ) -> bool {
        let Some((target, map)) = self.source_of(key, held) else {
            self.interrupt(key);
            return false;
        };
        let Some(state) = self.surfaces.get_mut(&key) else {
            return false;
        };
        let local = local_point(state.placed, at);
        let Some(input) = state.interaction.released(&map, local, button) else {
            return false;
        };
        let done = !state.interaction.is_holding();
        if done {
            state.native.window.release_pointer();
            // Nothing says that the pointer left while it was held.
            state.hover = state.placed.contains(at);
            if state.hover {
                state.native.window.watch_pointer();
            }
        }
        let outside = !state.hover;
        self.forward(target, Some(input));
        if done && outside {
            self.pointer_left(key);
            let gpu = self.gpu.as_ref();
            if let Some(state) = self.surfaces.get_mut(&key) {
                state.hot = None;
                sync_controls(state, gpu);
            }
        }
        true
    }

    fn forward_wheel(&mut self, key: u32, at: Point, held: HeldKeys, x: i32, y: i32) {
        let Some((mut target, map)) = self.source_of(key, held) else {
            return;
        };
        if !self.is_for_source(key, &map, at, held) {
            return;
        }
        let Some(state) = self.surfaces.get_mut(&key) else {
            return;
        };
        let local = local_point(state.placed, at);
        if !state.interaction.is_holding() {
            target.window = window_hit(&target, map.nearest_source_point(local));
        }
        let input = state.interaction.scrolled(&map, local, x, y);
        self.forward(target, input);
    }

    /// The pointer moved over an overlay with no button held. Tells the
    /// source where it is, or that it is gone, and returns whether a press
    /// here would go to the source.
    fn forward_hover(&mut self, key: u32, at: Point, held: HeldKeys) -> bool {
        self.settle_interactive(key);
        let source = self.source_of(key, held);
        let on_source = source
            .as_ref()
            .is_some_and(|(_, map)| self.is_for_source(key, map, at, held));
        let Some(state) = self.surfaces.get_mut(&key) else {
            return false;
        };
        state.on_source = on_source;
        if let (true, Some((target, map))) = (on_source, source) {
            let local = local_point(state.placed, at);
            let input = state.interaction.moved(&map, local);
            self.forward(target, input);
        } else {
            self.pointer_left(key);
        }
        on_source
    }

    /// The pointer is no longer on the picture.
    fn pointer_left(&mut self, key: u32) {
        let target = self.last_target(key);
        let Some(state) = self.surfaces.get_mut(&key) else {
            return;
        };
        state.on_source = false;
        let input = state.interaction.left();
        self.forward(target, input);
    }

    /// Ends what the source is in the middle of: held buttons come up.
    fn interrupt(&mut self, key: u32) {
        let target = self.last_target(key);
        let Some(state) = self.surfaces.get_mut(&key) else {
            return;
        };
        state.on_source = false;
        if state.interaction == Interaction::default() {
            return;
        }
        if state.interaction.is_holding() {
            state.native.window.release_pointer();
            // Nothing said so if the pointer left while it was held. This
            // makes the system say it now.
            state.native.window.watch_pointer();
        }
        let inputs = state.interaction.interrupted();
        self.forward(target, inputs);
    }

    /// The source an overlay was forwarding to, also when it no longer may.
    fn last_target(&self, key: u32) -> InputTarget {
        let state = self.surfaces.get(&key);
        let session = state
            .and_then(|state| state.session)
            .and_then(|session| self.sessions.get(&session));
        InputTarget {
            overlay: state.map_or(OverlayId(0), |state| state.overlay),
            source: session.map_or(SourceTarget::window(0), |session| session.target),
            source_size: session.map_or(Size::new(1, 1), |session| session.source_size),
            keys: state.map_or(0, |state| state.given_keys),
            window: None,
            drift: Size::new(0, 0),
        }
    }

    fn forward(&mut self, target: InputTarget, inputs: impl IntoIterator<Item = SourceInput>) {
        for input in inputs {
            self.forwarder.send(target, input);
            for state in self.surfaces.values_mut() {
                if state.overlay == target.overlay {
                    state.given_keys = target.keys;
                }
            }
        }
    }

    // ---- Moving, resizing and the controls ------------------------------

    fn pointer_down(&mut self, key: u32, at: Point, layout: &mut Option<DesktopLayout>) {
        // The window is not where it belongs, so there is nothing to grab.
        if self.desktop_is_settling() {
            return;
        }
        let others: Vec<Rect> = self
            .surfaces
            .iter()
            .filter(|(other, state)| **other != key && state.spec.visible)
            .map(|(_, state)| state.placed)
            .collect();
        let excluded = self
            .surfaces
            .get(&key)
            .is_some_and(|state| self.excluded(&state.spec));
        let gpu = self.gpu.as_ref();
        let Some(state) = self.surfaces.get_mut(&key) else {
            return;
        };
        if state.spec.click_through || state.drag.is_some() || state.pressed.is_some() {
            return;
        }
        let displaced = settle_place(state, &self.events);
        let local = local_point(state.placed, at);
        if let Some((controls, ..)) = state.controls_for {
            if let Some(control) = controls.control_at(local) {
                state.pressed = Some(control);
                state.native.window.capture_pointer();
                return;
            }
            // On an interactive overlay the bar is a place to move it by.
            if controls.is_on_bar(local) && !state.spec.interactive {
                return;
            }
        }
        let band = scaled(GRIP_WIDTH, scale_of(&state.native.window));
        let grip = grip_at(state.placed.size(), local.x, local.y, band);
        let layout = layout.get_or_insert_with(sources::desktop_layout);
        state.drag = Some(Drag::begin(grip, state.placed, at, layout, others));
        state.native.window.capture_pointer();
        // The overlay the user takes hold of comes to the front.
        state.native.window.raise();
        show_cursor_for(grip);
        sync_controls(state, gpu);
        sync_shadow(state, excluded);
        if displaced {
            self.refresh_picture(key);
        }
    }

    fn pointer_move(
        &mut self,
        key: u32,
        at: Point,
        held: HeldKeys,
        layout: &mut Option<DesktopLayout>,
    ) {
        let on_source = self.forward_hover(key, at, held);
        let excluded = self
            .surfaces
            .get(&key)
            .is_some_and(|state| self.excluded(&state.spec));
        let settling = self.desktop_is_settling();
        let gpu = self.gpu.as_ref();
        let Some(state) = self.surfaces.get_mut(&key) else {
            return;
        };
        if !state.hover {
            state.hover = true;
            state.native.window.watch_pointer();
        }
        if state.pressed.is_some() {
            return;
        }
        let Some(drag) = state.drag.as_ref() else {
            let displaced = !settling && settle_place(state, &self.events);
            let local = local_point(state.placed, at);
            let scale = scale_of(&state.native.window);
            let controls = controls_layout(state, scale);
            state.hot = controls.and_then(|controls| controls.control_at(local));
            let on_bar = controls.is_some_and(|controls| controls.is_on_bar(local));
            if on_source {
                show_forwarding_cursor(state.spec.input_refused);
            } else {
                show_cursor_for(if on_bar {
                    Grip::Move
                } else {
                    grip_at(
                        state.placed.size(),
                        local.x,
                        local.y,
                        scaled(GRIP_WIDTH, scale),
                    )
                });
            }
            sync_controls(state, gpu);
            if displaced {
                sync_shadow(state, excluded);
                self.refresh_picture(key);
            }
            return;
        };
        let keys = drag_keys();
        let options = DragOptions {
            snap: (state.spec.snap && !keys.no_snap).then_some(state.spec.snap_distance),
            lock_aspect: state.spec.aspect_locked != keys.flip_aspect_lock,
        };
        let layout = layout.get_or_insert_with(sources::desktop_layout);
        let frame = drag.frame_at(at, layout, options);
        if frame == state.placed {
            return;
        }
        let window = &state.native.window;
        if let Err(error) = window.set_rect(window_rect(frame)) {
            tracing::debug!(%error, "an overlay could not follow the pointer");
            return;
        }
        let resized = frame.size() != state.placed.size();
        state.placed = frame;
        if resized
            && let (Some(swap), Ok(size)) = (state.native.swap.as_mut(), window.client_size())
        {
            // Stretched until the next frame is drawn at the new size.
            let _ = swap.stretch_to(size);
        }
        sync_shadow(state, excluded);
        if resized {
            self.refresh_picture(key);
        }
    }

    /// The button came up at `at`, or the pointer was taken away (`None`).
    fn pointer_up(&mut self, key: u32, at: Option<Point>) {
        let excluded = self
            .surfaces
            .get(&key)
            .is_some_and(|state| self.excluded(&state.spec));
        let gpu = self.gpu.as_ref();
        let Some(state) = self.surfaces.get_mut(&key) else {
            return;
        };
        if let Some(control) = state.pressed.take() {
            state.native.window.release_pointer();
            // A press counts when the button comes up on the same control.
            let released_on = at.and_then(|at| {
                let (controls, ..) = state.controls_for?;
                controls.control_at(local_point(state.placed, at))
            });
            if released_on == Some(control) {
                self.events.send(BackendEvent::ControlPressed {
                    overlay: state.overlay,
                    control,
                });
            }
            return;
        }
        let Some(drag) = state.drag.take() else {
            return;
        };
        state.native.window.release_pointer();
        if let Some(at) = at {
            // Nothing says that the pointer left while it was held.
            state.hover = state.placed.contains(at);
            if state.hover {
                state.native.window.watch_pointer();
            } else {
                state.hot = None;
            }
        }
        let start = drag.start_frame();
        let moved = state.placed != start;
        let redraw = state.placed.size() != start.size()
            || scale_of(&state.native.window) != state.drawn_scale;
        if moved {
            // The engine's record follows; its next description has this
            // frame, and the window is already there.
            state.spec.frame = state.placed;
            state.reported.report(state.placed);
            self.events.send(BackendEvent::SurfaceMoved {
                overlay: state.overlay,
                frame: state.placed,
            });
        }
        sync_shadow(state, excluded);
        sync_controls(state, gpu);
        if redraw {
            self.refresh_picture(key);
        }
    }

    pub(crate) fn connect(&mut self, session: SessionId, key: u32) -> Result<(), BackendError> {
        let running = self
            .sessions
            .get(&session)
            .is_some_and(|session| session.capture.is_some());
        // An overlay that lost its swap chain with a device gets a new one
        // here at the latest.
        self.restore_surfaces();
        let state = self.surfaces.get_mut(&key).ok_or_else(released)?;
        state.pending = None;
        if !running {
            state.session = None;
            return Err(BackendError::Failed("the session has ended".into()));
        }
        state.session = Some(session);
        state.pacer.reset();
        let wants_frame = state.spec.visible && (!state.spec.frozen || state.blank);
        if wants_frame {
            self.want_fresh_frame(Some(session), true);
        }
        Ok(())
    }

    pub(crate) fn disconnect(&mut self, session: SessionId, key: u32) {
        self.interrupt(key);
        if let Some(state) = self.surfaces.get(&key) {
            self.forwarder.withdraw(state.overlay);
        }
        if let Some(state) = self.surfaces.get_mut(&key)
            && state.session == Some(session)
        {
            state.session = None;
            state.pending = None;
            // The frame it was to stop on will not come from this source.
            if state.stop_by.take().is_some() {
                state.blank = false;
            }
            // The picture a frozen overlay keeps belongs to this source. It
            // must never be drawn with a description made for another one.
            state.still = None;
            if let Some(swap) = state.native.swap.as_mut() {
                swap.forget_source_textures();
            }
        }
    }

    // ---- Device loss ----------------------------------------------------

    /// Replaces the graphics device and everything made on it.
    ///
    /// Every capture ends with [`SessionEndReason::DeviceLost`]; the engine
    /// starts them again. Overlay windows stay where they are and get a new
    /// swap chain, empty until the first frame of the restarted capture.
    pub(crate) fn device_lost(&mut self) {
        self.stats.device_losses += 1;
        self.drop_device();
        if self.surfaces.is_empty() {
            // The next overlay or capture creates a device.
            return;
        }
        match GpuDevice::new(AdapterPreference::Auto) {
            Ok(gpu) => self.install_device(gpu),
            // The engine starts the captures again, and that asks for a
            // device once more.
            Err(error) => tracing::warn!(%error, "could not replace the lost graphics device"),
        }
    }

    /// Ends every capture with [`SessionEndReason::DeviceLost`] and gives up
    /// the device with everything made on it.
    fn drop_device(&mut self) {
        let ids: Vec<SessionId> = self.sessions.keys().copied().collect();
        for id in ids {
            self.end_session(id, SessionEndReason::DeviceLost);
        }
        for state in self.surfaces.values_mut() {
            state.pending = None;
            state.ready = false;
            state.blank = true;
            // What it shows goes with the device: it waits for a picture
            // like any other overlay now, without a time limit.
            state.stop_by = None;
            // Both were made on the device that is going.
            state.still = None;
            state.controls_for = None;
            state.native.swap = None;
            state.native.owed = false;
        }
        let pooled = self.pool.drain().count();
        self.stats.surfaces_destroyed += pooled as u64;
        self.comparer = None;
        // Everything made on the old device is gone before the device goes.
        self.gpu = None;
        self.stats.has_device = false;
    }

    /// Moves back to a real GPU when the overlays run on the software
    /// renderer only because the GPU was away when its device was lost (a
    /// driver update takes it away for a few seconds). Nothing reports that
    /// the GPU is back, so the loop looks for it, at growing intervals.
    fn return_to_hardware(&mut self, now: Duration) {
        if self.hardware_probe_due.is_none_or(|due| now < due) {
            return;
        }
        match GpuDevice::new(AdapterPreference::Auto) {
            Ok(gpu) if gpu.kind() == AdapterKind::Hardware => {
                tracing::info!("the GPU is back: moving the overlays to it");
                self.drop_device();
                self.install_device(gpu);
            }
            _ => {
                self.hardware_probe_wait =
                    (self.hardware_probe_wait * 2).min(HARDWARE_PROBE_LONGEST);
                self.hardware_probe_due = Some(now + self.hardware_probe_wait);
            }
        }
    }

    /// Takes a new device into use: watches it for removal and gives every
    /// overlay that is without a swap chain a new one.
    fn install_device(&mut self, gpu: GpuDevice) {
        if !gpu.signal_removal(self.removed.raw()) {
            // A removal is then noticed at the next draw or frame only.
            tracing::debug!("the graphics device cannot report its removal");
        }
        let hardware = gpu.kind() == AdapterKind::Hardware;
        // A software device after a hardware one is a stand-in.
        self.hardware_probe_wait = HARDWARE_PROBE_FIRST;
        self.hardware_probe_due =
            (self.had_hardware && !hardware).then(|| self.now() + HARDWARE_PROBE_FIRST);
        self.had_hardware |= hardware;
        self.gpu = Some(gpu);
        self.stats.has_device = true;
        self.restore_surfaces();
    }

    /// Builds the swap chain of every overlay that has none, which is the
    /// case after a device loss. An overlay whose swap chain cannot be built
    /// now is tried again when it is connected to a capture.
    fn restore_surfaces(&mut self) {
        let Some(gpu) = self.gpu.as_ref() else {
            return;
        };
        for state in self.surfaces.values_mut() {
            if state.native.swap.is_some() {
                continue;
            }
            let window = &state.native.window;
            let rebuilt = window.client_size().and_then(|size| {
                let mut swap = OverlaySurface::new(gpu, window.hwnd(), size)?;
                swap.set_opacity(opacity(state.spec.opacity_percent))?;
                Ok(swap)
            });
            match rebuilt {
                Ok(swap) => {
                    state.native.swap = Some(swap);
                    state.failing = false;
                }
                Err(error) => {
                    if !state.failing {
                        state.failing = true;
                        tracing::warn!(%error, "could not rebuild an overlay");
                    }
                }
            }
        }
    }

    // ---- Diagnostics ----------------------------------------------------

    /// See [`crate::WindowsBackend::ignore_changed_regions`].
    pub(crate) fn ignore_changed_regions(&mut self) {
        self.trust_regions = false;
    }

    pub(crate) fn stats(&self) -> BackendStats {
        BackendStats {
            live_sessions: self.sessions.len(),
            live_surfaces: self.surfaces.len(),
            pooled_surfaces: self.pool.len(),
            video_memory_bytes: self.gpu.as_ref().and_then(GpuDevice::video_memory_bytes),
            ..self.stats
        }
    }

    fn surface_of(&self, overlay: OverlayId) -> Option<&SurfaceState> {
        self.surfaces
            .values()
            .find(|state| state.overlay == overlay)
    }

    pub(crate) fn probe(&self, overlay: OverlayId) -> Option<SurfaceProbe> {
        let state = self.surface_of(overlay)?;
        let window = &state.native.window;
        let rect = window.rect().ok()?;
        let shown = state
            .native
            .swap
            .as_ref()
            .map_or(0.0, OverlaySurface::opacity);
        Some(SurfaceProbe {
            native_window: window.raw_handle() as usize as u64,
            frame: Rect::new(rect.x, rect.y, rect.width, rect.height),
            visible: window.is_visible(),
            always_on_top: window.is_always_on_top(),
            click_through: window.is_click_through(),
            excluded_from_capture: window.is_excluded_from_capture(),
            opacity_percent: (shown * 100.0).round() as u8,
            connected: state.session.is_some(),
            frames_presented: state.frames_presented,
            scale_percent: scale_of(window),
            shadow: state
                .native
                .shadow
                .as_ref()
                .filter(|shadow| shadow.is_visible())
                .and_then(ShadowWindow::rect),
            shadow_below: state
                .native
                .shadow
                .as_ref()
                .is_some_and(|shadow| shadow.is_below(window)),
            shadow_excluded_from_capture: state
                .native
                .shadow
                .as_ref()
                .is_some_and(ShadowWindow::is_excluded_from_capture),
            controls_shown: state
                .native
                .swap
                .as_ref()
                .is_some_and(OverlaySurface::shows_controls),
            dragging: state.drag.is_some(),
            holds_still: state.still.is_some(),
            owed_picture: state.blank,
        })
    }

    /// Copies the picture the overlay shows: what it presented last, which
    /// is nothing but transparency before its first frame.
    pub(crate) fn read_back(&self, overlay: OverlayId) -> Option<Image> {
        let swap = self.surface_of(overlay)?.native.swap.as_ref()?;
        let buffer = swap.front_buffer().ok()?;
        read_texture(self.gpu.as_ref()?, &buffer).ok()
    }

    pub(crate) fn record_presentations(&mut self, record: bool) -> Vec<Presentation> {
        let recorded = self.recorder.take().unwrap_or_default();
        self.recorder = record.then(Vec::new);
        recorded
    }

    pub(crate) fn finish_input(&self, timeout: Duration) {
        self.forwarder.finish(timeout);
    }

    pub(crate) fn quit(&mut self) {
        self.quit = true;
    }
}

/// [`AtomicU8`] value of a session that has not ended.
const RUNNING: u8 = 0;

fn encode(reason: SessionEndReason) -> u8 {
    match reason {
        SessionEndReason::SourceClosed => 1,
        SessionEndReason::StoppedBySystem => 2,
        SessionEndReason::DeviceLost => 3,
        SessionEndReason::Failed => 4,
        // Only the engine says this, about an overlay without a session.
        SessionEndReason::NotRestored => 4,
    }
}

/// Reads the flag a session's handle shares with the overlay thread.
pub(crate) fn decode(value: u8) -> Option<SessionEndReason> {
    match value {
        RUNNING => None,
        1 => Some(SessionEndReason::SourceClosed),
        2 => Some(SessionEndReason::StoppedBySystem),
        3 => Some(SessionEndReason::DeviceLost),
        _ => Some(SessionEndReason::Failed),
    }
}

/// The shortest time between two frames the system should deliver for
/// `demand`.
/// Makes the overlays of a session forget the capture textures they
/// remember, so that textures the capture gave up are freed.
fn forget_textures(surfaces: &mut BTreeMap<u32, SurfaceState>, session: SessionId) {
    for state in surfaces.values_mut() {
        if state.session == Some(session)
            && let Some(swap) = state.native.swap.as_mut()
        {
            swap.forget_source_textures();
        }
    }
}

/// How long to wait for the frame a source was asked for. Where the system
/// limits the rate of a capture, it holds this frame back like any other.
fn fresh_frame_answer(demand: Option<RefreshRate>) -> Duration {
    FRESH_FRAME_ANSWER + update_interval(demand).unwrap_or_default()
}

/// What the system is asked to capture for a source.
fn capture_target(target: SourceTarget) -> CaptureTarget {
    match target {
        SourceTarget::Monitor { id } => CaptureTarget::Monitor(sources::monitor_handle(id)),
        SourceTarget::Window { id } => CaptureTarget::Window(sources::window_handle(id)),
    }
}

/// Whether a source is a window that is minimized now.
fn is_minimized(target: SourceTarget) -> bool {
    match target {
        SourceTarget::Monitor { .. } => false,
        // SAFETY: a plain call that takes any handle value.
        SourceTarget::Window { id } => unsafe { IsIconic(sources::window_handle(id)) }.as_bool(),
    }
}

/// Whether everything that changed in a frame of a monitor is an overlay's
/// own last frame becoming visible: every changed part is exactly the place
/// on that monitor of a visible overlay that presented a moment ago, which
/// is what the system reports for a present. Anything smaller is something
/// else under the overlay, such as the mouse pointer, and overlays are not
/// in the capture, so that is the monitor's own content. `false` whenever
/// the system did not say what changed, or says nothing did.
fn only_own_presents(
    changed: Option<&[ChangedRegion]>,
    origin: (i32, i32),
    size: Size,
    surfaces: &BTreeMap<u32, SurfaceState>,
    now: Duration,
) -> bool {
    let Some(changed) = changed.filter(|changed| !changed.is_empty()) else {
        return false;
    };
    let presenting: Vec<ChangedRegion> = surfaces
        .values()
        .filter(|state| {
            state.spec.visible
                && state
                    .last_present
                    .is_some_and(|at| now.saturating_sub(at) <= OWN_PRESENT_WINDOW)
        })
        .filter_map(|state| place_on_monitor(state.placed, origin, size))
        .collect();
    changed.iter().all(|region| presenting.contains(region))
}

/// Whether `frame` shows exactly what the frame handed on before it showed.
/// Keeps what the next question needs. With `accept` the frame is handed on
/// whatever it shows.
fn is_echo(
    echo: &mut EchoCheck,
    gpu: &GpuDevice,
    comparer: &mut Option<FrameComparer>,
    frame: &Frame,
    accept: bool,
    now: Duration,
) -> crate::Result<bool> {
    if accept {
        echo.watch.forget_copy();
        return Ok(false);
    }
    if echo.watch.compares()
        && let Some(copy) = echo.copy.as_ref()
    {
        let comparer = match comparer {
            Some(comparer) => comparer,
            None => comparer.insert(FrameComparer::new(gpu)?),
        };
        if comparer.is_same(gpu, frame, copy)? {
            echo.watch.same();
            return Ok(true);
        }
        echo.watch.different(now);
    }
    if echo.watch.wants_copy(now) {
        echo.copy = Some(copy_frame_reusing(gpu, frame, echo.copy.take())?);
        echo.watch.copied();
    }
    Ok(false)
}

/// The part of `frame`, which is in desktop pixels, that lies on the monitor
/// of `size` at `origin`, in pixels of that monitor. `None` when no part does.
fn place_on_monitor(frame: Rect, origin: (i32, i32), size: Size) -> Option<ChangedRegion> {
    let left = i64::from(frame.x) - i64::from(origin.0);
    let top = i64::from(frame.y) - i64::from(origin.1);
    let right = (left + i64::from(frame.width)).min(i64::from(size.width));
    let bottom = (top + i64::from(frame.height)).min(i64::from(size.height));
    let (left, top) = (left.max(0), top.max(0));
    if right <= left || bottom <= top {
        return None;
    }
    let part = [left, top, right - left, bottom - top].map(|value| i32::try_from(value).ok());
    match part {
        [Some(x), Some(y), Some(width), Some(height)] => Some([x, y, width, height]),
        _ => None,
    }
}

/// Whether a visible overlay of the session lost its picture with a device.
fn has_blank(surfaces: &BTreeMap<u32, SurfaceState>, session: SessionId) -> bool {
    surfaces
        .values()
        .any(|state| state.session == Some(session) && state.blank && state.spec.visible)
}

/// Scale of the monitor a window is on, in percent.
fn scale_of(window: &OverlayWindow) -> u32 {
    (window.dpi() * 100 / BASE_DPI).max(1)
}

/// Takes over where the window really is when the system moved it without
/// anyone asking: a monitor went away, or the arrangement changed. The
/// pointer is then tested against the real place, and the engine learns
/// it. Returns whether the place changed.
fn settle_place(state: &mut SurfaceState, events: &EventSink) -> bool {
    let Ok(real) = state.native.window.rect() else {
        return false;
    };
    let real = Rect::new(real.x, real.y, real.width, real.height);
    if real == state.placed || real.width == 0 || real.height == 0 {
        return false;
    }
    state.placed = real;
    state.spec.frame = real;
    state.reported.report(real);
    events.send(BackendEvent::SurfaceMoved {
        overlay: state.overlay,
        frame: real,
    });
    true
}

/// A desktop pixel as a point of the overlay at `placed`.
fn local_point(placed: Rect, at: Point) -> Point {
    Point {
        x: at.x.saturating_sub(placed.x),
        y: at.y.saturating_sub(placed.y),
    }
}

/// Where the floating controls of an overlay are, when it may show any.
fn controls_layout(state: &SurfaceState, scale_percent: u32) -> Option<ControlLayout> {
    let spec = &state.spec;
    if !spec.show_controls || !spec.visible || spec.click_through {
        return None;
    }
    ControlLayout::for_surface(state.placed.size(), scale_percent)
        .map(|layout| layout.with_interactive(spec.interactive))
}

/// Whether a description lets the pointer through to the source. While the
/// picture stands still the user cannot see what a click would hit, so a
/// frozen overlay does not.
fn forwards_input(spec: &SurfaceSpec) -> bool {
    spec.interactive && spec.visible && !spec.frozen && !spec.click_through
}

/// Shows, repaints or takes away the floating controls of an overlay so
/// they match its state: there while the pointer is on the overlay and the
/// user is not dragging it.
fn sync_controls(state: &mut SurfaceState, gpu: Option<&GpuDevice>) {
    let wanted = state.hover && state.drag.is_none();
    let key: Option<ControlsKey> = wanted
        .then(|| controls_layout(state, scale_of(&state.native.window)))
        .flatten()
        .map(|layout| (layout, state.spec.frozen, state.hot));
    if key == state.controls_for {
        return;
    }
    state.controls_for = None;
    let Some(swap) = state.native.swap.as_mut() else {
        return;
    };
    match (key, gpu) {
        (Some((layout, frozen, hot)), Some(gpu)) => {
            let image = controls::paint(&layout, frozen, hot);
            match swap.show_controls(gpu, &image, (layout.bar.x, layout.bar.y)) {
                Ok(()) => state.controls_for = key,
                Err(error) => {
                    // A lost device is noticed by the next frame.
                    tracing::debug!(%error, "an overlay could not show its controls");
                    swap.hide_controls();
                }
            }
        }
        _ => swap.hide_controls(),
    }
}

/// Brings the shadow of an overlay in line with its state: there while the
/// style asks for one and the overlay is shown, right below the overlay,
/// and away while the user resizes (its picture is painted for one size).
fn sync_shadow(state: &mut SurfaceState, excluded: bool) {
    if !state.spec.style.shadow {
        state.native.shadow = None;
        return;
    }
    let resizing = state
        .drag
        .as_ref()
        .is_some_and(|drag| matches!(drag.grip(), Grip::Resize(_)));
    if !state.spec.visible || resizing {
        if let Some(shadow) = state.native.shadow.as_ref() {
            shadow.hide();
        }
        return;
    }
    let layout = ShadowLayout::for_overlay(
        state.placed,
        u32::from(state.spec.style.corner_radius),
        scale_of(&state.native.window),
    );
    let opacity = state.spec.opacity_percent;
    let window = &state.native.window;
    let slot = &mut state.native.shadow;
    let placed = (|| -> crate::Result<()> {
        let shadow = match slot {
            Some(shadow) => shadow,
            None => slot.insert(ShadowWindow::new()?),
        };
        shadow.place(&layout, opacity)?;
        if shadow.is_excluded_from_capture() != excluded {
            shadow.set_excluded_from_capture(excluded)?;
        }
        if !shadow.is_below(window) {
            shadow.put_below(window);
        }
        if !shadow.is_visible() {
            shadow.show();
        }
        Ok(())
    })();
    match placed {
        Ok(()) => state.shadow_failing = false,
        Err(error) => {
            // The overlay works without its shadow.
            *slot = None;
            if !state.shadow_failing {
                state.shadow_failing = true;
                tracing::warn!(%error, "an overlay could not show its shadow");
            }
        }
    }
}

fn update_interval(demand: Option<RefreshRate>) -> Option<Duration> {
    demand.map(|rate| rate.frame_interval() * UPDATE_INTERVAL_PERCENT / 100)
}

fn opacity(percent: u8) -> f32 {
    f32::from(percent.min(100)) / 100.0
}

fn window_rect(frame: Rect) -> WindowRect {
    WindowRect {
        x: frame.x,
        y: frame.y,
        width: frame.width.max(1),
        height: frame.height.max(1),
    }
}

/// A crop in source pixels. The engine keeps crops inside the source; one
/// that starts left of or above it is cut at the edge.
fn source_crop(crop: Rect) -> SourceCrop {
    let cut_left = u32::try_from(-i64::from(crop.x.min(0))).unwrap_or(u32::MAX);
    let cut_top = u32::try_from(-i64::from(crop.y.min(0))).unwrap_or(u32::MAX);
    SourceCrop {
        x: u32::try_from(crop.x).unwrap_or(0),
        y: u32::try_from(crop.y).unwrap_or(0),
        width: crop.width.saturating_sub(cut_left),
        height: crop.height.saturating_sub(cut_top),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn end_reasons_survive_the_shared_flag() {
        assert_eq!(decode(RUNNING), None);
        for reason in [
            SessionEndReason::SourceClosed,
            SessionEndReason::StoppedBySystem,
            SessionEndReason::DeviceLost,
            SessionEndReason::Failed,
        ] {
            assert_eq!(decode(encode(reason)), Some(reason));
        }
    }

    #[test]
    fn a_crop_is_passed_on_in_source_pixels() {
        let crop = source_crop(Rect::new(10, 20, 300, 200));
        assert_eq!(
            (crop.x, crop.y, crop.width, crop.height),
            (10, 20, 300, 200)
        );
    }

    #[test]
    fn a_crop_that_starts_outside_the_source_is_cut_at_its_edge() {
        let crop = source_crop(Rect::new(-10, -5, 300, 200));
        assert_eq!((crop.x, crop.y, crop.width, crop.height), (0, 0, 290, 195));
    }

    #[test]
    fn the_system_is_asked_for_a_little_more_than_the_rate_shown() {
        assert_eq!(update_interval(None), None);
        let interval = update_interval(Some(RefreshRate::Fps30)).expect("a limit");
        assert!(interval < RefreshRate::Fps30.frame_interval());
        assert!(interval > RefreshRate::Fps60.frame_interval());
    }

    #[test]
    fn an_overlays_place_is_given_in_pixels_of_the_monitor_and_cut_at_its_edge() {
        // A monitor left of the primary one: its pixels start at -1920.
        let origin = (-1920, 0);
        let size = Size::new(1920, 1080);
        assert_eq!(
            place_on_monitor(Rect::new(-1900, 20, 200, 150), origin, size),
            Some([20, 20, 200, 150])
        );
        // Half on the next monitor.
        assert_eq!(
            place_on_monitor(Rect::new(-100, 1000, 200, 150), origin, size),
            Some([1820, 1000, 100, 80])
        );
        assert_eq!(
            place_on_monitor(Rect::new(10, 10, 200, 150), origin, size),
            None
        );
    }

    #[test]
    fn opacity_is_a_fraction() {
        assert_eq!(opacity(100), 1.0);
        assert_eq!(opacity(50), 0.5);
        assert_eq!(opacity(250), 1.0);
    }
}
