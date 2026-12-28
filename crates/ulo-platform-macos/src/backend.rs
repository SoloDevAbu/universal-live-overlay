//! The macOS implementation of the capture engine's platform contract
//! (`ulo_core::engine`): ScreenCaptureKit sessions, pooled overlay panels,
//! and the path of a frame between them.
//!
//! ```text
//! engine worker thread          capture thread (one per session)
//!   MacBackend                    ScreenCaptureKit sample
//!     ├─ MacSession ── Hub ◄────────┘  newest frame, pacing, drawing
//!     └─ MacSurface ── panel (main thread) + presenter (drawn from the hub)
//! ```
//!
//! AppKit objects live on the main thread. The backend reaches them with
//! [`on_main`], which waits a bounded time, so the engine must not be called
//! from the main thread while that thread is expected to answer.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use objc2::MainThreadMarker;
use objc2::rc::autoreleasepool;
use objc2_app_kit::NSScreen;
use objc2_foundation::{NSNumber, NSOperatingSystemVersion, NSProcessInfo, NSString};
use ulo_core::desktop::DesktopLayout;
use ulo_core::engine::{
    BackendCapabilities, BackendError, BackendEvent, CaptureBackend, CaptureSession, CaptureTarget,
    EventSink, MonitorInfo, OverlayId, OverlaySurface, PermissionState, SensitiveText,
    SessionEndReason, SessionId, SessionKey, SessionTuning, SourceInfo, SourceList, SurfacePool,
    SurfaceSpec, WindowInfo,
};
use ulo_core::forward::{Forwarder, SourceInput};
use ulo_core::{Point, Rect, Size};

use crate::activity::ActivityGauge;
use crate::capture::{self, OwnWindows, ShareableContent, StreamEvents, WindowDetails};
use crate::desktop::{self, Desktop, Display, PointRect};
use crate::gpu::GpuContext;
use crate::hub::{Hub, Outlet, SharedView, SourceRef, SourceSpec, View, lock};
use crate::input::{self, EventInput, InputRecord, Recorder};
use crate::main_thread::{MainBound, on_main};
use crate::overlay::{OverlayOptions, OverlayPanel};
use crate::pointer::{Binding, DragKeys, Manner, Places, PointerAction};
use crate::stats::PresenterStats;
use crate::synthetic::SyntheticSource;
use crate::watch::DesktopWatch;
use crate::{MacError, is_capture_supported};

/// How long a list of sources is reused. The engine asks for a source's
/// description and starts its capture right after; both use one list.
const CONTENT_MAX_AGE: Duration = Duration::from_millis(500);

/// Windows smaller than this on either side are helper windows nobody wants
/// to mirror. In points.
const MIN_WINDOW_SIDE: f64 = 16.0;

/// How often, and how long apart, a display capture asks the system for a
/// list that names this app. The window server takes a moment to tell
/// ScreenCaptureKit about a window that was just created.
const OWN_APP_ATTEMPTS: u32 = 10;
const OWN_APP_RETRY: Duration = Duration::from_millis(100);

/// The macOS release from which ScreenCaptureKit shows windows that ask to
/// be left out of captures.
const SHARING_TYPE_IGNORED_FROM: isize = 15;

/// How a [`MacBackend`] differs from the one the application runs on. For
/// tests and benchmarks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacBackendOptions {
    /// Feed monitor captures with generated frames of this size instead of
    /// ScreenCaptureKit. Needs no permission and gives a source that changes
    /// with every frame, which a hosted build machine's screen does not.
    pub synthetic_frames: Option<Size>,
    /// List and capture this process's own windows. The application never
    /// does: an overlay showing the app itself is not a use.
    pub capture_own_windows: bool,
    /// How many closed overlay windows are kept for reuse.
    pub pool_capacity: usize,
}

impl Default for MacBackendOptions {
    fn default() -> Self {
        Self {
            synthetic_frames: None,
            capture_own_windows: false,
            pool_capacity: SurfacePool::<()>::DEFAULT_CAPACITY,
        }
    }
}

/// Counts of what a backend holds, for tests, benchmarks and diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BackendDiagnostics {
    /// Capture sessions that exist, ended or not.
    pub sessions: usize,
    /// Overlay windows ever created.
    pub panels_created: u64,
    /// Overlay windows that came out of the pool instead of being created.
    pub panels_reused: u64,
    /// Overlay windows destroyed. Each one that showed a frame costs the
    /// memory described in docs/PROGRESS.md (Phase 1M).
    pub panels_destroyed: u64,
    /// Idle overlay windows waiting in the pool.
    pub panels_pooled: usize,
    /// Whether the app currently tells the system that it does live work.
    pub live_activity: bool,
}

#[derive(Debug, Default)]
struct Counters {
    sessions: AtomicUsize,
    panels_created: AtomicU64,
    panels_reused: AtomicU64,
    panels_destroyed: AtomicU64,
}

/// The statistics of every overlay that exists, by overlay.
type StatsRegistry = Arc<Mutex<HashMap<u64, (OverlayId, Arc<PresenterStats>)>>>;

/// The session a surface shows, if any. Shared with the surface's window,
/// which asks for a new picture while the user resizes it.
pub(crate) type HubLink = Arc<Mutex<Weak<Hub>>>;

/// An overlay's window as the system has it, read back from the window
/// itself. For tests and diagnostics.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SurfaceProbe {
    /// Where the window is, in desktop pixels.
    pub frame: Rect,
    /// Size of the picture, in pixels.
    pub pixel_size: Size,
    /// Position and size of the window in AppKit points: x, y, width, height.
    pub points: (f64, f64, f64, f64),
    /// Scale of the display the overlay is laid out for.
    pub scale_percent: u32,
    pub visible: bool,
    pub opacity_percent: u8,
    pub click_through: bool,
    pub always_on_top: bool,
    pub excluded_from_capture: bool,
    pub has_shadow: bool,
    /// Whether the picture is declared free of transparent parts.
    pub opaque: bool,
    /// Whether the floating controls are on screen.
    pub controls_shown: bool,
    /// Whether the user is moving or resizing the overlay right now.
    pub dragging: bool,
}

/// The window of an overlay that exists, with what else depends on the
/// display it is on.
#[derive(Clone)]
struct OpenWindow {
    overlay: OverlayId,
    panel: Weak<MainBound<OverlayPanel>>,
    view: SharedView,
    hub: HubLink,
}

type OpenWindows = Arc<Mutex<HashMap<u64, OpenWindow>>>;

/// Puts the windows back where they belong after the displays changed: the
/// system moves windows off a display that goes away, and a place in desktop
/// pixels can be another one in points afterwards.
fn follow_desktop(mtm: MainThreadMarker, windows: &OpenWindows) {
    let open: Vec<(u64, OpenWindow)> = lock(windows)
        .iter()
        .map(|(key, window)| (*key, window.clone()))
        .collect();
    let desktop = Desktop::current();
    if desktop.displays().is_empty() {
        return;
    }
    for (key, window) in open {
        let Some(panel) = window.panel.upgrade() else {
            continue;
        };
        let panel = panel.get(mtm);
        let Some(status) = panel.view().status().filter(|status| !status.dragging) else {
            continue;
        };
        let placement = Placement::of(&desktop, status.placed);
        let points = placement.points;
        if panel.frame() != (points.x, points.y, points.width, points.height) {
            panel.set_frame(
                points.x,
                points.y,
                points.width,
                points.height,
                placement.pixel_size,
            );
        }
        panel.view().set_scale(placement.scale_percent);
        let rescaled = {
            let mut view = lock(&window.view);
            let old = std::mem::replace(&mut view.scale_percent, placement.scale_percent);
            old != placement.scale_percent
        };
        let hub = lock(&window.hub).upgrade();
        if rescaled && let Some(hub) = hub {
            // Corners and borders are drawn for the scale.
            hub.refresh(key, false, false);
        }
    }
}

/// One native overlay window with the way frames get into it. Outlives the
/// overlay it was created for when it goes through the pool.
struct Panel {
    native: Arc<MainBound<OverlayPanel>>,
    outlet: Outlet,
    counters: Arc<Counters>,
}

impl Drop for Panel {
    fn drop(&mut self) {
        self.counters
            .panels_destroyed
            .fetch_add(1, Ordering::Relaxed);
    }
}

/// Where a frame in desktop pixels puts a window.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Placement {
    /// In AppKit points.
    points: PointRect,
    pixel_size: Size,
    /// Scale of the display the window lands on.
    scale_percent: u32,
}

impl Placement {
    fn of(desktop: &Desktop, frame: Rect) -> Self {
        let (points, scale) = desktop.to_appkit(frame);
        Self {
            points,
            pixel_size: frame.size(),
            scale_percent: (scale * 100.0).round().max(1.0) as u32,
        }
    }
}

/// Makes a window match `spec`. With `old`, only what differs from it is
/// touched, so a window the user has just moved is not put back by an
/// unrelated change.
fn apply_to_panel(
    panel: &OverlayPanel,
    old: Option<&SurfaceSpec>,
    spec: &SurfaceSpec,
    placement: &Placement,
) {
    let changed =
        |differs: fn(&SurfaceSpec, &SurfaceSpec) -> bool| old.is_none_or(|old| differs(old, spec));
    let view = panel.view();
    // A frame that only repeats where the user has just put the window is
    // not applied: the window is there, or already on its way elsewhere in
    // the user's hand.
    let moved = changed(|a, b| a.frame != b.frame) && view.takes_frame(spec.frame);
    if moved {
        let points = placement.points;
        panel.set_frame(
            points.x,
            points.y,
            points.width,
            points.height,
            placement.pixel_size,
        );
    }
    if changed(|a, b| a.opacity_percent != b.opacity_percent) {
        panel.set_opacity(f64::from(spec.opacity_percent) / 100.0);
    }
    if changed(|a, b| a.click_through != b.click_through) {
        panel.set_click_through(spec.click_through);
    }
    if changed(|a, b| a.always_on_top != b.always_on_top) {
        panel.set_always_on_top(spec.always_on_top);
    }
    if changed(|a, b| a.exclude_from_capture != b.exclude_from_capture) {
        panel.set_excluded_from_capture(spec.exclude_from_capture);
    }
    if changed(|a, b| a.style != b.style) {
        panel.set_style(&spec.style);
    }
    view.configure(
        Manner::of(spec),
        moved.then_some(spec.frame),
        placement.scale_percent,
    );
    if changed(|a, b| a.visible != b.visible) {
        if spec.visible {
            panel.show();
        } else {
            panel.hide();
        }
    }
}

fn main_thread_busy() -> BackendError {
    BackendError::Failed("the main thread did not answer in time".to_owned())
}

fn backend_error(error: MacError) -> BackendError {
    match error {
        MacError::PermissionDenied => BackendError::PermissionDenied,
        MacError::SourceUnavailable => BackendError::SourceNotFound,
        // The messages carry system error codes at most, see `MacError`.
        other => BackendError::Failed(other.to_string()),
    }
}

fn os_at_least(major: isize) -> bool {
    NSProcessInfo::processInfo().isOperatingSystemAtLeastVersion(NSOperatingSystemVersion {
        majorVersion: major,
        minorVersion: 0,
        patchVersion: 0,
    })
}

/// Whether a window belongs in the list of sources.
fn is_listable(window: &WindowDetails, own_process: i32, include_own: bool) -> bool {
    let Some(process) = window.process_id else {
        return false;
    };
    // Layer 0 holds normal application windows. Menus, the Dock, overlays
    // and other floating panels are on other layers.
    window.layer == 0
        && (include_own || process != own_process)
        && window.frame.width >= MIN_WINDOW_SIDE
        && window.frame.height >= MIN_WINDOW_SIDE
        // Applications keep unnamed, never-shown windows around. A window
        // that is not on screen counts only when it has a title, which is
        // what a minimized window, or one on another Space, looks like.
        && (window.on_screen || !window.title.reveal().is_empty())
}

fn window_info(window: &WindowDetails, desktop: &Desktop) -> WindowInfo {
    WindowInfo {
        id: u64::from(window.id),
        title: window.title.clone(),
        app_name: window.app_name.clone(),
        app_key: window.app_key.clone(),
        bounds: desktop.to_pixels(window.frame),
        minimized: !window.on_screen,
    }
}

fn monitor_info(
    desktop: &Desktop,
    display: &Display,
    name: Option<&String>,
    index: usize,
) -> MonitorInfo {
    MonitorInfo {
        id: u64::from(display.id),
        name: name
            .cloned()
            .unwrap_or_else(|| format!("Display {}", index + 1)),
        stable_key: desktop.identifying_key(display),
        bounds: desktop.pixel_bounds(display.id).unwrap_or_default(),
        scale_percent: display.scale_percent(),
        primary: display.primary,
    }
}

/// The names the system shows for the displays, by display id. AppKit knows
/// them, so this runs on the main thread.
fn display_names(mtm: MainThreadMarker) -> HashMap<u32, String> {
    let key = NSString::from_str("NSScreenNumber");
    NSScreen::screens(mtm)
        .iter()
        .filter_map(|screen| {
            let number = screen
                .deviceDescription()
                .objectForKey(&key)?
                .downcast::<NSNumber>()
                .ok()?;
            Some((
                number.unsignedIntValue(),
                screen.localizedName().to_string(),
            ))
        })
        .collect()
}

/// The capture engine's backend on macOS.
pub struct MacBackend {
    events: EventSink,
    options: MacBackendOptions,
    /// Created with the first overlay, so an app that shows none never
    /// touches the GPU.
    gpu: Option<Arc<GpuContext>>,
    pool: SurfacePool<Panel>,
    gauge: Arc<ActivityGauge>,
    counters: Arc<Counters>,
    stats: StatsRegistry,
    /// Where the visible overlays are, for snapping one to another.
    places: Arc<Places>,
    /// Gives the input of interactive overlays to their sources. Shared
    /// with the overlays' windows, which are where it comes in.
    forwarder: Arc<Mutex<Forwarder>>,
    /// What went to sources of generated frames, which take no input.
    recorded: InputRecord,
    /// The windows of the overlays that exist, for [`MacBackend::probe`]
    /// and [`MacBackend::pointer`].
    windows: OpenWindows,
    /// Started with the first overlay.
    watch: Option<MainBound<DesktopWatch>>,
    content: Option<(Instant, Arc<ShareableContent>)>,
    next_surface_key: u64,
}

impl std::fmt::Debug for MacBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacBackend")
            .field("options", &self.options)
            .field("diagnostics", &self.diagnostics())
            .finish_non_exhaustive()
    }
}

impl MacBackend {
    /// The backend the application runs on. Cheap, touches neither the
    /// screen nor the GPU, and may be called on any thread.
    pub fn new(events: EventSink) -> Self {
        Self::with_options(events, MacBackendOptions::default())
    }

    pub fn with_options(events: EventSink, options: MacBackendOptions) -> Self {
        let recorded = InputRecord::default();
        let record = options.synthetic_frames.map(|_| recorded.clone());
        let forwarder = Forwarder::new(events.clone(), move || match record {
            Some(record) => Box::new(Recorder(record)),
            None => Box::new(EventInput::new()),
        });
        Self {
            events,
            options,
            forwarder: Arc::new(Mutex::new(forwarder)),
            recorded,
            gpu: None,
            pool: SurfacePool::new(options.pool_capacity),
            gauge: Arc::new(ActivityGauge::default()),
            counters: Arc::new(Counters::default()),
            stats: Arc::default(),
            places: Arc::default(),
            windows: OpenWindows::default(),
            watch: None,
            content: None,
            next_surface_key: 0,
        }
    }

    pub fn diagnostics(&self) -> BackendDiagnostics {
        BackendDiagnostics {
            sessions: self.counters.sessions.load(Ordering::Relaxed),
            panels_created: self.counters.panels_created.load(Ordering::Relaxed),
            panels_reused: self.counters.panels_reused.load(Ordering::Relaxed),
            panels_destroyed: self.counters.panels_destroyed.load(Ordering::Relaxed),
            panels_pooled: self.pool.len(),
            live_activity: self.gauge.held(),
        }
    }

    /// The frame statistics of every overlay that exists, in the order the
    /// overlays were created.
    pub fn surface_stats(&self) -> Vec<(OverlayId, Arc<PresenterStats>)> {
        let mut stats: Vec<_> = lock(&self.stats).values().cloned().collect();
        stats.sort_by_key(|(overlay, _)| *overlay);
        stats
    }

    fn window_of(&self, overlay: OverlayId) -> Option<Arc<MainBound<OverlayPanel>>> {
        lock(&self.windows)
            .values()
            .filter(|window| window.overlay == overlay)
            .find_map(|window| window.panel.upgrade())
    }

    /// An overlay's window as the system has it right now. `None` for an
    /// overlay that does not exist, or when the main thread does not answer.
    pub fn probe(&self, overlay: OverlayId) -> Option<SurfaceProbe> {
        let window = self.window_of(overlay)?;
        on_main(move |mtm| {
            let panel = window.get(mtm);
            let status = panel.view().status()?;
            let pixel_size = panel.pixel_size();
            let points = panel.frame();
            Some(SurfaceProbe {
                frame: status.placed,
                pixel_size,
                points,
                scale_percent: if points.2 > 0.0 {
                    (f64::from(pixel_size.width) * 100.0 / points.2).round() as u32
                } else {
                    0
                },
                visible: panel.is_visible(),
                opacity_percent: (panel.opacity() * 100.0).round().clamp(0.0, 100.0) as u8,
                click_through: panel.is_click_through(),
                always_on_top: panel.is_always_on_top(),
                excluded_from_capture: panel.is_excluded_from_capture(),
                has_shadow: panel.has_shadow(),
                opaque: panel.is_opaque(),
                controls_shown: status.controls_shown,
                dragging: status.dragging,
            })
        })
        .ok()
        .flatten()
    }

    /// Does to an overlay what the user's pointer would do at `at`, a
    /// position in desktop pixels: the path of a real mouse event from the
    /// point where its position is known. For tests, which have no mouse.
    /// Returns whether the overlay exists.
    pub fn pointer(
        &self,
        overlay: OverlayId,
        action: PointerAction,
        at: Point,
        keys: DragKeys,
    ) -> bool {
        let Some(window) = self.window_of(overlay) else {
            return false;
        };
        on_main(move |mtm| window.get(mtm).view().act(action, at, keys)).is_ok()
    }

    /// What interactive overlays gave to their sources since the last call,
    /// on a backend with generated frames. Any other gives it to the system.
    pub fn take_forwarded_input(&self) -> Vec<SourceInput> {
        std::mem::take(&mut lock(&self.recorded))
    }

    /// Bytes of GPU memory the process holds, once an overlay has existed.
    pub fn gpu_allocated_bytes(&self) -> Option<u64> {
        self.gpu.as_ref().map(|gpu| gpu.allocated_bytes())
    }

    /// Name of the GPU, once an overlay has existed.
    pub fn gpu_name(&self) -> Option<String> {
        self.gpu.as_ref().map(|gpu| gpu.device_name())
    }

    /// Follows changes of the displays from now on.
    fn watch_desktop(&mut self) {
        if self.watch.is_some() {
            return;
        }
        let windows = self.windows.clone();
        let events = self.events.clone();
        // Without an answer the next overlay asks again.
        self.watch = on_main(move |mtm| {
            let watch = DesktopWatch::new(mtm, move |mtm| {
                follow_desktop(mtm, &windows);
                events.send(BackendEvent::DesktopChanged);
            });
            MainBound::new(mtm, watch)
        })
        .ok();
    }

    fn is_synthetic(&self) -> bool {
        self.options.synthetic_frames.is_some()
    }

    /// `Ok` when capture can be attempted.
    fn check_ready(&self) -> Result<(), BackendError> {
        if !is_capture_supported() {
            return Err(BackendError::Unsupported);
        }
        if self.permission() == PermissionState::Denied {
            return Err(BackendError::PermissionDenied);
        }
        Ok(())
    }

    fn gpu(&mut self) -> Result<Arc<GpuContext>, BackendError> {
        if let Some(gpu) = &self.gpu {
            return Ok(gpu.clone());
        }
        let gpu = GpuContext::new().map_err(backend_error)?;
        self.gpu = Some(gpu.clone());
        Ok(gpu)
    }

    /// What ScreenCaptureKit offers right now. `fresh` asks the system again
    /// even when a recent answer is at hand.
    fn content(&mut self, fresh: bool) -> Result<Arc<ShareableContent>, BackendError> {
        if !fresh
            && let Some((at, content)) = &self.content
            && at.elapsed() < CONTENT_MAX_AGE
        {
            return Ok(content.clone());
        }
        let content = Arc::new(ShareableContent::current().map_err(backend_error)?);
        self.content = Some((Instant::now(), content.clone()));
        Ok(content)
    }

    fn windows(&mut self, fresh: bool) -> Result<Vec<WindowDetails>, BackendError> {
        if self.is_synthetic() {
            return Ok(Vec::new());
        }
        let own_process = std::process::id() as i32;
        let include_own = self.options.capture_own_windows;
        Ok(self
            .content(fresh)?
            .window_details()
            .into_iter()
            .filter(|window| is_listable(window, own_process, include_own))
            .collect())
    }

    fn find_window(&mut self, id: u64) -> Result<WindowDetails, BackendError> {
        let id = u32::try_from(id).map_err(|_| BackendError::SourceNotFound)?;
        let mut window = self
            .windows(false)?
            .into_iter()
            .find(|window| window.id == id)
            .ok_or(BackendError::SourceNotFound)?;
        // ScreenCaptureKit's list can be a moment old, and it goes on naming
        // a window for a while after it was closed. The window server knows.
        window.frame = desktop::window_bounds(id).ok_or(BackendError::SourceNotFound)?;
        Ok(window)
    }

    fn start_feed(
        &mut self,
        hub: &Arc<Hub>,
        target: capture::CaptureTarget,
    ) -> Result<Feed, BackendError> {
        if let Some(size) = self.options.synthetic_frames {
            let mut feed = Feed::Synthetic { source: None, size };
            feed.restart(hub)?;
            return Ok(feed);
        }
        let (content, own_windows) = match target {
            // The list a moment old is good enough to find a window in; the
            // system refuses the start itself when it has gone since.
            capture::CaptureTarget::Window(_) => (self.content(false)?, OwnWindows::Include),
            // Only a test shows the app's own windows in a display capture.
            capture::CaptureTarget::Display(_) if self.options.capture_own_windows => {
                (self.content(false)?, OwnWindows::Include)
            }
            // Overlays, and the app's own window, never show up in a display
            // capture: an overlay showing itself is a hall of mirrors. The
            // filter can only name this app once the system lists it, which
            // needs a list made after the overlay's window was created.
            capture::CaptureTarget::Display(_) => {
                let mut content = self.content(true)?;
                for _ in 1..OWN_APP_ATTEMPTS {
                    if content.lists_this_app() {
                        break;
                    }
                    std::thread::sleep(OWN_APP_RETRY);
                    content = self.content(true)?;
                }
                (content, OwnWindows::Exclude)
            }
        };
        let frames = hub.clone();
        let idle = hub.clone();
        let stopped = hub.clone();
        let settings = hub.settings();
        let session = capture::CaptureSession::start_with_events(
            &content,
            target,
            &settings,
            own_windows,
            move |frame| frames.frame(frame),
            StreamEvents {
                idle: Some(Box::new(move || idle.idle())),
                stopped: Some(Box::new(move |code| stopped.stopped(code))),
            },
        )
        .map_err(|error| match error {
            // ScreenCaptureKit rejected the source itself.
            MacError::Capture(_) => BackendError::SourceRefused,
            other => backend_error(other),
        })?;
        hub.set_control(session.control(), settings);
        Ok(Feed::Stream { _session: session })
    }
}

impl CaptureBackend for MacBackend {
    type Session = MacSession;
    type Surface = MacSurface;

    fn capabilities(&self) -> BackendCapabilities {
        BackendCapabilities {
            capture_supported: is_capture_supported(),
            can_hide_cursor: true,
            // Windows can ask to be left out of captures, but from macOS 15
            // on ScreenCaptureKit, which today's recorders use, shows them
            // anyway. Promising it there would be a lie.
            can_exclude_from_capture: !os_at_least(SHARING_TYPE_IGNORED_FROM),
            needs_permission: !self.is_synthetic(),
            can_forward_input: true,
            input_needs_permission: !self.is_synthetic(),
        }
    }

    fn permission(&self) -> PermissionState {
        if self.is_synthetic() || capture::has_permission() {
            PermissionState::Granted
        } else {
            PermissionState::Denied
        }
    }

    fn request_permission(&mut self) -> PermissionState {
        if !self.is_synthetic() && !capture::has_permission() {
            capture::request_permission();
        }
        self.permission()
    }

    fn input_permission(&self) -> PermissionState {
        if self.is_synthetic() || input::has_permission() {
            PermissionState::Granted
        } else {
            PermissionState::Denied
        }
    }

    fn finish_input(&mut self, timeout: Duration) {
        lock(&self.forwarder).finish(timeout);
    }

    fn request_input_permission(&mut self) -> PermissionState {
        if self.input_permission() == PermissionState::Denied {
            input::request_permission();
        }
        self.input_permission()
    }

    fn desktop_layout(&mut self) -> Option<DesktopLayout> {
        autoreleasepool(|_| {
            let desktop = Desktop::current();
            // Only AppKit knows what the menu bar and the Dock leave free.
            // Without the main thread every display counts as free.
            let desktop = match on_main(crate::pointer::work_areas) {
                Ok(work_areas) => desktop.with_work_areas(&work_areas),
                Err(_) => desktop,
            };
            Some(desktop.layout().clone())
        })
    }

    fn list_sources(&mut self) -> Result<SourceList, BackendError> {
        autoreleasepool(|_| {
            self.check_ready()?;
            let desktop = Desktop::current();
            // Without the main thread the monitors still get listed, under
            // plain names.
            let names = on_main(display_names).unwrap_or_default();
            let monitors = desktop
                .displays()
                .iter()
                .enumerate()
                .map(|(index, display)| {
                    monitor_info(&desktop, display, names.get(&display.id), index)
                })
                .collect();
            let windows = self
                .windows(true)?
                .iter()
                .map(|window| window_info(window, &desktop))
                .collect();
            // Windows on other Spaces are in the list like all others.
            Ok(SourceList {
                monitors,
                windows,
                ..SourceList::default()
            })
        })
    }

    fn source_info(&mut self, target: CaptureTarget) -> Result<SourceInfo, BackendError> {
        autoreleasepool(|_| {
            self.check_ready()?;
            let desktop = Desktop::current();
            match target {
                CaptureTarget::Monitor { id } => {
                    let id = u32::try_from(id).map_err(|_| BackendError::SourceNotFound)?;
                    let index = desktop
                        .displays()
                        .iter()
                        .position(|display| display.id == id)
                        .ok_or(BackendError::SourceNotFound)?;
                    let names = on_main(display_names).unwrap_or_default();
                    Ok(SourceInfo::Monitor(monitor_info(
                        &desktop,
                        &desktop.displays()[index],
                        names.get(&id),
                        index,
                    )))
                }
                CaptureTarget::Window { id } => {
                    let window = self.find_window(id)?;
                    Ok(SourceInfo::Window(window_info(&window, &desktop)))
                }
            }
        })
    }

    fn start_session(
        &mut self,
        id: SessionId,
        key: &SessionKey,
        tuning: &SessionTuning,
    ) -> Result<MacSession, BackendError> {
        autoreleasepool(|_| {
            self.check_ready()?;
            let desktop = Desktop::current();
            let mut window_scale = 1.0;
            let (source, target, source_size) = match key.target {
                CaptureTarget::Monitor { id } => {
                    let id = u32::try_from(id).map_err(|_| BackendError::SourceNotFound)?;
                    let display = desktop.display(id).ok_or(BackendError::SourceNotFound)?;
                    match self.options.synthetic_frames {
                        Some(size) => (
                            SourceRef::Synthetic,
                            capture::CaptureTarget::Display(id),
                            size,
                        ),
                        None => {
                            if !self.content(false)?.has_display(id) {
                                return Err(BackendError::SourceNotFound);
                            }
                            (
                                SourceRef::Display(id),
                                capture::CaptureTarget::Display(id),
                                display.pixel_size(),
                            )
                        }
                    }
                }
                CaptureTarget::Window { id } => {
                    let window = self.find_window(id)?;
                    window_scale = desktop.scale_at(window.frame);
                    let size = Size::new(
                        (window.frame.width * window_scale).round().max(0.0) as u32,
                        (window.frame.height * window_scale).round().max(0.0) as u32,
                    );
                    (
                        SourceRef::Window(window.id),
                        capture::CaptureTarget::Window(window.id),
                        size,
                    )
                }
            };
            if source_size.is_empty() {
                return Err(BackendError::SourceRefused);
            }
            let hub = Hub::new(
                id,
                SourceSpec {
                    source,
                    target: key.target,
                    size: source_size,
                    window_scale,
                    show_cursor: key.show_cursor,
                },
                *tuning,
                self.events.clone(),
                self.gauge.clone(),
            );
            let feed = match self.start_feed(&hub, target) {
                Ok(feed) => feed,
                Err(error) => {
                    hub.close();
                    return Err(error);
                }
            };
            self.counters.sessions.fetch_add(1, Ordering::Relaxed);
            Ok(MacSession {
                hub,
                feed: Some(feed),
                source_size,
                tuning: *tuning,
                counters: self.counters.clone(),
            })
        })
    }

    fn stop_session(&mut self, session: MacSession) {
        autoreleasepool(|_| drop(session));
    }

    fn create_surface(
        &mut self,
        overlay: OverlayId,
        spec: &SurfaceSpec,
    ) -> Result<MacSurface, BackendError> {
        autoreleasepool(|_| {
            let gpu = self.gpu()?;
            self.watch_desktop();
            let placement = Placement::of(&Desktop::current(), spec.frame);
            let pooled = self.pool.take();
            let counters = self.counters.clone();
            let spec = *spec;
            self.next_surface_key += 1;
            let key = self.next_surface_key;
            let link = HubLink::default();
            let view = Arc::new(Mutex::new(view_of(&spec, placement.scale_percent)));
            let binding = Binding {
                overlay,
                key,
                events: self.events.clone(),
                places: self.places.clone(),
                view: view.clone(),
                hub: link.clone(),
                forwarder: self.forwarder.clone(),
                redraw: {
                    let link = link.clone();
                    Arc::new(move || {
                        let hub = lock(&link).upgrade();
                        if let Some(hub) = hub {
                            hub.refresh(key, false, false);
                        }
                    })
                },
            };
            let panel = on_main(move |mtm| -> Result<Panel, MacError> {
                let panel = match pooled {
                    Some(panel) => {
                        counters.panels_reused.fetch_add(1, Ordering::Relaxed);
                        panel
                    }
                    None => {
                        let points = placement.points;
                        let native = OverlayPanel::new(
                            mtm,
                            gpu,
                            &OverlayOptions {
                                x: points.x,
                                y: points.y,
                                width: points.width,
                                height: points.height,
                                always_on_top: spec.always_on_top,
                                click_through: spec.click_through,
                                opacity: f64::from(spec.opacity_percent) / 100.0,
                                readable: false,
                            },
                        )?;
                        counters.panels_created.fetch_add(1, Ordering::Relaxed);
                        Panel {
                            outlet: Outlet::new(native.presenter()),
                            native: Arc::new(MainBound::new(mtm, native)),
                            counters,
                        }
                    }
                };
                // Everything is set, on a new window as on a reused one: a
                // window from the pool still looks like its last overlay.
                let native = panel.native.get(mtm);
                native.view().bind(binding);
                apply_to_panel(native, None, &spec, &placement);
                Ok(panel)
            })
            .map_err(|_| main_thread_busy())?
            .map_err(backend_error)?;

            lock(&self.stats).insert(key, (overlay, panel.outlet.stats().clone()));
            let view = Arc::new(Mutex::new(view_of(&spec, placement.scale_percent)));
            {
                let mut windows = lock(&self.windows);
                windows.retain(|_, window| window.panel.strong_count() > 0);
                windows.insert(
                    key,
                    OpenWindow {
                        overlay,
                        panel: Arc::downgrade(&panel.native),
                        view: view.clone(),
                        hub: link.clone(),
                    },
                );
            }
            Ok(MacSurface {
                key,
                panel: Some(panel),
                view,
                applied: spec,
                hub: link,
                stats: self.stats.clone(),
            })
        })
    }

    fn release_surface(&mut self, mut surface: MacSurface) {
        autoreleasepool(|_| {
            if let Some(hub) = surface.session() {
                hub.detach(surface.key);
            }
            lock(&self.windows).remove(&surface.key);
            let Some(panel) = surface.panel.take() else {
                return;
            };
            // Out of sight first, then emptied, so the next overlay that
            // gets this window starts without a trace of this one. The
            // window stays on screen, fully transparent, while it is
            // emptied: a window that is off the screen may be given no
            // drawable. Emptying can wait for the GPU and for a drawable, so
            // it happens on the overlay's drawing queue, after anything
            // still on its way there, and never on the main thread.
            let native = panel.native.clone();
            let transparent = on_main(move |mtm| {
                let native = native.get(mtm);
                // The window stops acting for its overlay: no drag, no
                // controls, nothing for others to snap to.
                native.view().unbind();
                native.set_opacity(0.0);
                native.show();
            })
            .is_ok();
            let emptied = panel.outlet.clear() && transparent;
            let native = panel.native.clone();
            let hidden = on_main(move |mtm| native.get(mtm).hide()).is_ok();
            let emptied = emptied && hidden;
            panel.outlet.forget_source();
            panel.outlet.stats().reset();
            if emptied {
                // A full pool hands the window back, and it is destroyed.
                drop(self.pool.put(panel));
            }
        });
    }

    fn connect(
        &mut self,
        session: &mut MacSession,
        surface: &mut MacSurface,
    ) -> Result<(), BackendError> {
        let Some(panel) = &surface.panel else {
            return Err(BackendError::Failed("the overlay was released".to_owned()));
        };
        if let Some(previous) = surface.session() {
            previous.detach(surface.key);
            panel.outlet.drain();
        }
        surface.set_session(Weak::new());
        if session.hub.ended().is_some() {
            return Err(BackendError::Failed("the capture has ended".to_owned()));
        }
        session
            .hub
            .attach(surface.key, panel.outlet.clone(), surface.view.clone());
        surface.set_session(Arc::downgrade(&session.hub));
        Ok(())
    }

    fn disconnect(&mut self, session: &mut MacSession, surface: &mut MacSurface) {
        let connected_here = surface
            .session()
            .is_some_and(|hub| Arc::ptr_eq(&hub, &session.hub));
        if connected_here {
            session.hub.detach(surface.key);
            surface.set_session(Weak::new());
            // The last frame stays on screen; the frames it was drawn from
            // are let go once the overlay has finished with them.
            if let Some(panel) = &surface.panel {
                panel.outlet.forget_source();
            }
        }
    }
}

/// Where a session's frames come from.
enum Feed {
    /// Held so that the capture stops when the session goes.
    Stream { _session: capture::CaptureSession },
    Synthetic {
        /// `None` while nobody wants frames: the generator's timer is gone.
        source: Option<SyntheticSource>,
        size: Size,
    },
}

impl Feed {
    /// Starts the generator again at the rate now demanded, or leaves it
    /// stopped without a demand. Does nothing for a real capture.
    fn restart(&mut self, hub: &Arc<Hub>) -> Result<(), BackendError> {
        let Self::Synthetic { source, size } = self else {
            return Ok(());
        };
        // Stopping waits for a frame that is being delivered, which in turn
        // takes the hub's lock: this must not be called with that lock held.
        *source = None;
        let interval = hub.settings().frame_interval;
        if interval >= Duration::from_secs(1) {
            return Ok(());
        }
        let fps = (1.0 / interval.as_secs_f64()).round() as u32;
        let frames = hub.clone();
        *source = Some(
            SyntheticSource::start(*size, fps, move |frame| frames.frame(frame))
                .map_err(backend_error)?,
        );
        Ok(())
    }
}

/// One running capture and the overlays connected to it.
pub struct MacSession {
    hub: Arc<Hub>,
    /// `None` only while the session is being dropped.
    feed: Option<Feed>,
    source_size: Size,
    tuning: SessionTuning,
    counters: Arc<Counters>,
}

impl std::fmt::Debug for MacSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacSession")
            .field("hub", &self.hub)
            .field("tuning", &self.tuning)
            .finish_non_exhaustive()
    }
}

impl CaptureSession for MacSession {
    fn source_size(&self) -> Size {
        self.source_size
    }

    fn tune(&mut self, tuning: &SessionTuning) -> Result<(), BackendError> {
        if *tuning == self.tuning {
            return Ok(());
        }
        let rate_changed = tuning.demand != self.tuning.demand;
        self.tuning = *tuning;
        // A real stream is asked to change and does so on its own time.
        self.hub.tune(*tuning);
        if rate_changed
            && self.hub.ended().is_none()
            && let Some(feed) = &mut self.feed
        {
            feed.restart(&self.hub)?;
        }
        Ok(())
    }

    fn ended(&self) -> Option<SessionEndReason> {
        self.hub.ended()
    }

    fn source_title(&self) -> Option<SensitiveText> {
        self.hub.source_title()
    }
}

impl Drop for MacSession {
    fn drop(&mut self) {
        // First no more drawing, then the capture is stopped, which waits
        // for a frame that is being delivered right now.
        self.hub.close();
        drop(self.feed.take());
        self.counters.sessions.fetch_sub(1, Ordering::Relaxed);
    }
}

/// One overlay window as the engine holds it.
pub struct MacSurface {
    /// Names the surface towards hubs and the statistics registry. Unlike
    /// the overlay id it is never reused.
    key: u64,
    /// `None` once the surface has been released.
    panel: Option<Panel>,
    view: SharedView,
    /// The description applied last.
    applied: SurfaceSpec,
    /// The session this surface shows, if any.
    hub: HubLink,
    stats: StatsRegistry,
}

impl MacSurface {
    fn session(&self) -> Option<Arc<Hub>> {
        lock(&self.hub).upgrade()
    }

    fn set_session(&self, hub: Weak<Hub>) {
        *lock(&self.hub) = hub;
    }
}

/// What an overlay with this description wants drawn.
fn view_of(spec: &SurfaceSpec, scale_percent: u32) -> View {
    View {
        visible: spec.visible,
        frozen: spec.frozen,
        crop: spec.crop,
        rate: spec.refresh_rate,
        fit: spec.view,
        style: spec.style,
        scale_percent,
    }
}

impl std::fmt::Debug for MacSurface {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacSurface")
            .field("key", &self.key)
            .field("applied", &self.applied)
            .finish_non_exhaustive()
    }
}

impl OverlaySurface for MacSurface {
    fn apply(&mut self, spec: &SurfaceSpec) -> Result<(), BackendError> {
        let old = self.applied;
        if *spec == old {
            return Ok(());
        }
        let Some(panel) = &self.panel else {
            return Err(BackendError::Failed("the overlay was released".to_owned()));
        };
        // What only the drawing cares about does not go to the window.
        let mut for_window = *spec;
        for_window.crop = old.crop;
        for_window.view = old.view;
        for_window.refresh_rate = old.refresh_rate;
        let drawing_only = for_window == old;
        // Of the display the window was last placed on.
        let old_scale = lock(&self.view).scale_percent;
        let mut scale = old_scale;
        if !drawing_only {
            let placement = Placement::of(&Desktop::current(), spec.frame);
            let native = panel.native.clone();
            let new = *spec;
            on_main(move |mtm| apply_to_panel(native.get(mtm), Some(&old), &new, &placement))
                .map_err(|_| main_thread_busy())?;
            scale = placement.scale_percent;
        }
        *lock(&self.view) = view_of(spec, scale);
        self.applied = *spec;

        // A source that stands still sends no frame to show the change
        // with, and a frozen overlay takes none, so the picture is drawn
        // again: when the overlay comes back from hidden or frozen, stops
        // on a frame, shows another part, looks different, or has a
        // drawable of another size.
        let was_showing = old.visible && !old.frozen;
        let is_showing = spec.visible && !spec.frozen;
        let looks_different = spec.crop != old.crop
            || spec.view != old.view
            || spec.style != old.style
            || spec.frame.size() != old.frame.size()
            || scale != old_scale;
        let redraw = spec.visible && (looks_different || was_showing != is_showing || !old.visible);
        // The frame an overlay stops on is the newest at the moment it
        // stops showing new ones.
        let stops = spec.frozen && was_showing;
        if redraw && let Some(hub) = self.session() {
            hub.refresh(self.key, true, stops);
        }
        Ok(())
    }
}

impl Drop for MacSurface {
    fn drop(&mut self) {
        if let Some(hub) = self.session() {
            hub.detach(self.key);
        }
        lock(&self.stats).remove(&self.key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(layer: isize, on_screen: bool, title: &str, process: Option<i32>) -> WindowDetails {
        WindowDetails {
            id: 1,
            process_id: process,
            frame: PointRect {
                x: 0.0,
                y: 0.0,
                width: 800.0,
                height: 600.0,
            },
            on_screen,
            layer,
            title: title.into(),
            app_name: "App".into(),
            app_key: "com.example.app".into(),
        }
    }

    #[test]
    fn normal_windows_of_other_apps_are_listed() {
        assert!(is_listable(&window(0, true, "", Some(10)), 99, false));
        assert!(is_listable(
            &window(0, false, "Minimized", Some(10)),
            99,
            false
        ));
    }

    #[test]
    fn windows_nobody_would_mirror_are_left_out() {
        // Another layer: menus, the Dock, overlays.
        assert!(!is_listable(&window(3, true, "Panel", Some(10)), 99, false));
        // Off screen and unnamed: an application's hidden helper window.
        assert!(!is_listable(&window(0, false, "", Some(10)), 99, false));
        // No owner.
        assert!(!is_listable(&window(0, true, "Orphan", None), 99, false));
        // Too small.
        let mut tiny = window(0, true, "Tiny", Some(10));
        tiny.frame.height = 4.0;
        assert!(!is_listable(&tiny, 99, false));
    }

    #[test]
    fn the_apps_own_windows_are_listed_only_on_request() {
        let own = window(0, true, "Main", Some(99));
        assert!(!is_listable(&own, 99, false));
        assert!(is_listable(&own, 99, true));
    }

    #[test]
    fn a_window_is_described_in_desktop_pixels_without_logging_its_title() {
        let desktop = Desktop::current();
        let info = window_info(&window(0, false, "Bank statement", Some(10)), &desktop);
        assert_eq!(info.id, 1);
        assert!(info.minimized);
        assert_eq!(info.app_key.reveal(), "com.example.app");
        assert!(!format!("{info:?}").contains("Bank"));
    }

    #[test]
    fn a_new_backend_holds_nothing() {
        let backend = MacBackend::new(EventSink::discard());
        assert_eq!(
            backend.diagnostics(),
            BackendDiagnostics {
                sessions: 0,
                panels_created: 0,
                panels_reused: 0,
                panels_destroyed: 0,
                panels_pooled: 0,
                live_activity: false,
            }
        );
        assert!(backend.capabilities().capture_supported);
        assert!(backend.capabilities().can_hide_cursor);
        assert!(backend.surface_stats().is_empty());
        assert_eq!(backend.gpu_allocated_bytes(), None);
    }

    #[test]
    fn generated_frames_need_no_permission() {
        let backend = MacBackend::with_options(
            EventSink::discard(),
            MacBackendOptions {
                synthetic_frames: Some(Size::new(64, 36)),
                ..MacBackendOptions::default()
            },
        );
        assert_eq!(backend.permission(), PermissionState::Granted);
        assert!(!backend.capabilities().needs_permission);
    }
}
