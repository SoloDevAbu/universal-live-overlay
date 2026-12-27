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
//! - one timer: an overlay's next frame is due by its refresh rate, or a
//!   source owes a current frame;
//! - the swap chains that are holding a frame back because the compositor
//!   has not taken their previous one yet;
//! - the message queue of the overlay windows.
//!
//! Nothing polls. With no overlay showing a changing source, none of these
//! is ever signalled and the thread costs nothing.

use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ulo_core::engine::{
    BackendCapabilities, BackendError, BackendEvent, CaptureTarget as SourceTarget, EventSink,
    FramePacer, OverlayId, SessionEndReason, SessionId, SessionKey, SessionTuning, SourceInfo,
    SourceList, SurfacePool, SurfaceSpec,
};
use ulo_core::{Rect, RefreshRate, Size};
use windows::Foundation::Metadata::ApiInformation;
use windows::Win32::Foundation::{HANDLE, WAIT_FAILED, WAIT_OBJECT_0};
use windows::Win32::UI::WindowsAndMessaging::{
    MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, QS_ALLINPUT,
};
use windows::core::h;

use crate::capture::{
    CaptureOptions, CaptureTarget, ChangedRegion, WgcSession, is_capture_supported,
};
use crate::diagnostics::{Image, read_texture};
use crate::error::PlatformError;
use crate::event::{WakeEvent, WakeTimer};
use crate::frame::{Frame, FrameSource, PixelSize};
use crate::gpu::{AdapterKind, AdapterPreference, GpuDevice};
use crate::overlay::pump_messages;
use crate::sources;
use crate::surface::{OverlaySurface, SourceCrop};
use crate::time::QpcTime;
use crate::window::{OverlayWindow, WindowRect, use_physical_pixels_on_this_thread};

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
/// Buffer size of a window while it waits in the pool, so an idle window
/// holds no overlay-sized memory.
const POOLED_SIDE: u32 = 8;
/// A limit below the rate asked for leaves room for the jitter of the
/// system's own frame timing; the overlay's pacer makes the rate exact.
const UPDATE_INTERVAL_PERCENT: u32 = 80;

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
            match Runtime::new(events) {
                Ok(runtime) => {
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
    /// Frames of a monitor not handed on, because all that changed in them
    /// was an overlay showing its own last frame.
    pub frames_ignored: u64,
    /// The first changed part of the last frame of a monitor that was
    /// handed on, where the system reports it. For tests.
    pub last_monitor_change: Option<[i32; 4]>,
    /// Frames drawn and handed to the compositor, over all overlays.
    pub frames_presented: u64,
    /// How often the graphics device was rebuilt.
    pub device_losses: u64,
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
}

#[derive(Debug)]
struct SurfaceState {
    // Declared first: a frame's buffer goes back before anything else.
    pending: Option<Pending>,
    native: NativeSurface,
    overlay: OverlayId,
    /// The description as far as it has been applied to the window.
    spec: SurfaceSpec,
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
    /// The picture went with a lost device. Such an overlay takes one frame
    /// even while frozen, or it would stay an empty window.
    blank: bool,
}

#[derive(Debug)]
struct SessionState {
    /// Dropped as soon as the session has ended.
    capture: Option<WgcSession>,
    monitor: bool,
    demand: Option<RefreshRate>,
    source_size: Size,
    ended: Arc<AtomicU8>,
    /// When to make the source deliver a current frame, unless one arrived.
    fresh_due: Option<Duration>,
    /// Renewing the frame pool failed and the failure has been logged.
    renew_failing: bool,
    /// For a monitor: where its top left corner is on the desktop.
    origin: Option<(i32, i32)>,
    /// Until then every frame is handed on, see [`ACCEPT_ALL_FOR`].
    accept_all_until: Duration,
    /// The frames in the pool are from before the session was last without
    /// demand, and the source could not be asked for a current one yet.
    /// None of them is handed out; the loop keeps asking.
    stale: bool,
}

/// Everything the overlay thread owns.
pub(crate) struct Runtime {
    // Field order is drop order: frames and swap chains, then captures, then
    // the device they were made on.
    surfaces: BTreeMap<u32, SurfaceState>,
    sessions: BTreeMap<SessionId, SessionState>,
    pool: SurfacePool<NativeSurface>,
    gpu: Option<GpuDevice>,
    events: EventSink,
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
            gpu: None,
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
            waiting.clear();
            let next_due = self.draw_due(now, &mut waiting);
            let next_due = [next_due, self.next_fresh_due(), self.hardware_probe_due]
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

    fn next_fresh_due(&self) -> Option<Duration> {
        self.sessions
            .values()
            .filter(|session| session.demand.is_some())
            .filter_map(|session| session.fresh_due)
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
            let wanted = session.demand.is_some() || has_blank(&self.surfaces, id);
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
            if let Some(origin) = session.origin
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
            if session.monitor {
                self.stats.last_monitor_change =
                    changed.as_deref().and_then(|c| c.first().copied());
            }
            session.fresh_due = None;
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
                });
            }
        }
    }

    /// Makes sources deliver a current frame where one is owed and none came.
    fn renew_stale_sources(&mut self, now: Duration) {
        let mut lost = false;
        let Self {
            sessions, surfaces, ..
        } = self;
        for (id, session) in sessions.iter_mut() {
            if session.fresh_due.is_none_or(|due| due > now) {
                continue;
            }
            session.fresh_due = None;
            let Some(capture) = session.capture.as_mut() else {
                continue;
            };
            if session.demand.is_none() && !has_blank(surfaces, *id) {
                continue;
            }
            match capture.request_fresh_frame() {
                Ok(()) => {
                    session.accept_all_until = now + ACCEPT_ALL_FOR;
                    session.renew_failing = false;
                    session.stale = false;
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
        if lost {
            self.device_lost();
        }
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
            let drawn = state
                .native
                .window
                .client_size()
                .and_then(|size| swap.resize(gpu, size))
                .and_then(|()| swap.draw(gpu, &pending.frame, state.spec.crop.map(source_crop)))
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
                    state.last_present = Some(now);
                    state.frames_presented += 1;
                    stats.frames_presented += 1;
                    if let Some(recorder) = recorder {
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

    /// Starts a capture. Returns the size of the source and the flag the
    /// session's handle reads to learn that the capture has ended.
    pub(crate) fn start_session(
        &mut self,
        id: SessionId,
        key: &SessionKey,
        tuning: &SessionTuning,
    ) -> Result<(Size, Arc<AtomicU8>), BackendError> {
        if !is_capture_supported() {
            return Err(BackendError::Unsupported);
        }
        // Whether the source exists is asked first, so that a failure to
        // capture one that does can be told apart: the system refused it.
        self.source_info(key.target)?;
        let (target, monitor) = match key.target {
            SourceTarget::Monitor { id } => {
                (CaptureTarget::Monitor(sources::monitor_handle(id)), true)
            }
            SourceTarget::Window { id } => {
                (CaptureTarget::Window(sources::window_handle(id)), false)
            }
        };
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
                sources::monitor_info(id).map(|monitor| (monitor.bounds.x, monitor.bounds.y))
            }
            SourceTarget::Window { .. } => None,
        };
        let accept_all_until = self.now() + ACCEPT_ALL_FOR;
        capture.set_min_update_interval(update_interval(tuning.demand));
        let size = capture.source_size();
        let size = Size::new(size.width, size.height);
        let ended = Arc::new(AtomicU8::new(RUNNING));
        self.sessions.insert(
            id,
            SessionState {
                capture: Some(capture),
                monitor,
                demand: tuning.demand,
                source_size: size,
                ended: Arc::clone(&ended),
                fresh_due: None,
                renew_failing: false,
                origin,
                accept_all_until,
                stale: false,
            },
        );
        Ok((size, ended))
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
        }
        if resumed {
            // What waited in the pool is as old as the moment the last
            // overlay stopped looking. The source must send what it shows now.
            match capture.request_fresh_frame() {
                Ok(()) => {
                    session.accept_all_until = now + ACCEPT_ALL_FOR;
                    session.fresh_due = None;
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

    fn want_fresh_frame(&mut self, session: Option<SessionId>) {
        let now = self.now();
        if let Some(session) = session.and_then(|id| self.sessions.get_mut(&id))
            && session.capture.is_some()
            && session.fresh_due.is_none()
        {
            session.fresh_due = Some(now + FRESH_FRAME_WAIT);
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
                session: None,
                pacer: FramePacer::new(spec.refresh_rate),
                last_admitted: None,
                ready: false,
                frames_presented: 0,
                failing: false,
                last_present: None,
                blank: false,
            },
        );
        Ok(key)
    }

    pub(crate) fn release_surface(&mut self, key: u32) {
        let Some(state) = self.surfaces.remove(&key) else {
            return;
        };
        let SurfaceState {
            pending,
            mut native,
            ready,
            ..
        } = state;
        drop(pending);
        native.owed = ready;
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
        let window = &state.native.window;
        let mut wants_frame = false;

        // Each field is recorded as soon as the window has it, so that after
        // a failure the next description is compared with what is really there.
        if spec.frame != old.frame {
            window
                .set_rect(window_rect(spec.frame))
                .map_err(backend_error)?;
            state.spec.frame = spec.frame;
            if spec.frame.size() != old.frame.size() {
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
                state.pending = None;
            } else {
                state.pacer.reset();
                wants_frame = true;
            }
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

        let session = state.session;
        if wants_frame && spec.visible && (!spec.frozen || state.blank) {
            // A source that stands still sends nothing by itself, and the
            // overlay would keep its old picture.
            self.want_fresh_frame(session);
        }
        Ok(())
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
            self.want_fresh_frame(Some(session));
        }
        Ok(())
    }

    pub(crate) fn disconnect(&mut self, session: SessionId, key: u32) {
        if let Some(state) = self.surfaces.get_mut(&key)
            && state.session == Some(session)
        {
            state.session = None;
            state.pending = None;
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
            state.native.swap = None;
            state.native.owed = false;
        }
        let pooled = self.pool.drain().count();
        self.stats.surfaces_destroyed += pooled as u64;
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

    pub(crate) fn stats(&self) -> BackendStats {
        BackendStats {
            live_sessions: self.sessions.len(),
            live_surfaces: self.surfaces.len(),
            pooled_surfaces: self.pool.len(),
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
        .filter_map(|state| place_on_monitor(state.spec.frame, origin, size))
        .collect();
    changed.iter().all(|region| presenting.contains(region))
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
