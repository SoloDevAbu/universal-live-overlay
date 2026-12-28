//! A backend without an operating system.
//!
//! It keeps the same books a real backend keeps (which sessions run, which
//! surface shows which session, what is pooled) and lets a test play the
//! system's part: deliver frames, close a source, refuse a capture, fail a
//! call. Everything the engine promises is tested against it, and
//! development builds on systems without capture use it so the interface can
//! be worked on against real commands.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use crate::desktop::DesktopLayout;
use crate::engine::backend::{
    BackendCapabilities, BackendError, BackendEvent, CaptureBackend, CaptureSession, EventSink,
    OverlaySurface, PermissionState, SessionEndReason, SessionId, SessionKey, SessionTuning,
    SurfaceSpec,
};
use crate::engine::overlay::OverlayId;
use crate::engine::pacing::FramePacer;
use crate::engine::pool::SurfacePool;
use crate::engine::source::{
    CaptureTarget, MonitorInfo, SensitiveText, SourceInfo, SourceList, WindowInfo,
};
use crate::geometry::{Rect, Size};

/// A backend call that a test can make fail, see [`FakeHandle::fail_next`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FakeCall {
    ListSources,
    StartSession,
    CreateSurface,
    Connect,
    /// Only for [`FakeHandle::panic_next`]: it cannot fail.
    Disconnect,
    Tune,
    Apply,
}

/// Counts of what the fake backend holds and has done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FakeStats {
    /// Sessions running now.
    pub live_sessions: usize,
    /// Sessions ever started.
    pub sessions_started: u64,
    /// Overlay windows on loan to the engine now.
    pub live_surfaces: usize,
    /// Native windows ever built. Stays below the number of overlays ever
    /// created when the pool is doing its job.
    pub surfaces_built: u64,
    /// Windows waiting in the pool.
    pub pooled_surfaces: usize,
    /// Native windows destroyed because the pool was full.
    pub surfaces_destroyed: u64,
}

/// What a test can see of one session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeSessionView {
    pub id: SessionId,
    pub key: SessionKey,
    pub tuning: SessionTuning,
    /// The overlays whose surfaces show this session.
    pub connected: Vec<OverlayId>,
    /// Frames delivered while somebody wanted them.
    pub frames_captured: u64,
}

/// What a test can see of one overlay window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeSurfaceView {
    pub spec: SurfaceSpec,
    pub session: Option<SessionId>,
    /// Frames drawn since the window was handed out.
    pub frames_presented: u64,
    /// Which native window this is. The same number again means a reused window.
    pub native_window: u32,
    /// For every description applied since the window was handed out, the
    /// session it was connected to at that moment.
    pub applied_while_on: Vec<Option<SessionId>>,
}

#[derive(Debug)]
struct SessionState {
    key: SessionKey,
    tuning: SessionTuning,
    ended: Option<SessionEndReason>,
    frames_captured: u64,
    /// The title of a captured window when it was last listed.
    title: Option<SensitiveText>,
}

#[derive(Debug)]
struct SurfaceState {
    overlay: OverlayId,
    spec: SurfaceSpec,
    session: Option<SessionId>,
    pacer: FramePacer,
    frames_presented: u64,
    applied_while_on: Vec<Option<SessionId>>,
}

#[derive(Debug)]
struct State {
    sources: SourceList,
    /// What the backend says about the desktop itself, if a test set it.
    layout: Option<DesktopLayout>,
    refused: BTreeSet<CaptureTarget>,
    captured_sizes: BTreeMap<CaptureTarget, Size>,
    new_sessions_end: Option<SessionEndReason>,
    permission: PermissionState,
    input_permission: PermissionState,
    capabilities: BackendCapabilities,
    /// `None` stands for a call that goes well before the next failure.
    failures: BTreeMap<FakeCall, VecDeque<Option<BackendError>>>,
    panics: BTreeSet<FakeCall>,
    sessions: BTreeMap<SessionId, SessionState>,
    /// Windows on loan, by native window number.
    surfaces: BTreeMap<u32, SurfaceState>,
    pool: SurfacePool<u32>,
    stats: FakeStats,
    sink: EventSink,
}

impl State {
    fn fail(&mut self, call: FakeCall) -> Result<(), BackendError> {
        assert!(!self.panics.remove(&call), "the backend panics");
        match self.failures.get_mut(&call).and_then(VecDeque::pop_front) {
            Some(Some(error)) => Err(error),
            Some(None) | None => Ok(()),
        }
    }

    fn check_permission(&self) -> Result<(), BackendError> {
        match self.permission {
            PermissionState::Granted => Ok(()),
            PermissionState::Denied => Err(BackendError::PermissionDenied),
        }
    }
}

type Shared = Arc<Mutex<State>>;

fn lock(shared: &Shared) -> MutexGuard<'_, State> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The fake backend. Keep a [`FakeHandle`] from [`FakeBackend::handle`] to
/// steer and inspect it after the engine has taken ownership.
#[derive(Debug)]
pub struct FakeBackend {
    shared: Shared,
}

/// A session of the fake backend.
#[derive(Debug)]
pub struct FakeSession {
    id: SessionId,
    source_size: Size,
    shared: Shared,
}

/// An overlay window of the fake backend.
#[derive(Debug)]
pub struct FakeSurface {
    native_window: u32,
    shared: Shared,
}

/// Steers and inspects a [`FakeBackend`] from a test.
#[derive(Debug, Clone)]
pub struct FakeHandle {
    shared: Shared,
}

impl FakeBackend {
    /// A backend with no sources that drops its events.
    pub fn new() -> Self {
        Self::with_events(EventSink::discard())
    }

    /// A backend with no sources that reports to `sink`.
    pub fn with_events(sink: EventSink) -> Self {
        Self {
            shared: Arc::new(Mutex::new(State {
                sources: SourceList::default(),
                layout: None,
                refused: BTreeSet::new(),
                captured_sizes: BTreeMap::new(),
                new_sessions_end: None,
                permission: PermissionState::Granted,
                input_permission: PermissionState::Granted,
                capabilities: BackendCapabilities {
                    capture_supported: true,
                    can_hide_cursor: true,
                    can_exclude_from_capture: true,
                    needs_permission: false,
                    can_forward_input: true,
                    input_needs_permission: false,
                },
                failures: BTreeMap::new(),
                panics: BTreeSet::new(),
                sessions: BTreeMap::new(),
                surfaces: BTreeMap::new(),
                pool: SurfacePool::default(),
                stats: FakeStats::default(),
                sink,
            })),
        }
    }

    /// A backend with two monitors and three windows, for development builds.
    pub fn with_sample_sources(sink: EventSink) -> Self {
        let backend = Self::with_events(sink);
        backend.handle().set_sources(sample_sources());
        backend
    }

    pub fn handle(&self) -> FakeHandle {
        FakeHandle {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl Default for FakeBackend {
    fn default() -> Self {
        Self::new()
    }
}

/// Made-up sources with nothing personal in them.
pub fn sample_sources() -> SourceList {
    let monitor = |id, name: &str, x, primary| MonitorInfo {
        id,
        name: name.to_owned(),
        stable_key: format!("sample-monitor-{id}"),
        bounds: Rect::new(x, 0, 1920, 1080),
        scale_percent: 100,
        primary,
    };
    let window = |id, title: &str, app: &str, bounds| WindowInfo {
        id,
        title: title.into(),
        app_name: app.into(),
        app_key: format!("sample.{}", app.to_lowercase()).into(),
        bounds,
        minimized: false,
    };
    SourceList {
        monitors: vec![
            monitor(1, "Sample monitor 1", 0, true),
            monitor(2, "Sample monitor 2", 1920, false),
        ],
        windows: vec![
            window(
                101,
                "Sample video",
                "Player",
                Rect::new(200, 120, 1280, 720),
            ),
            window(
                102,
                "Sample document",
                "Editor",
                Rect::new(80, 60, 900, 1000),
            ),
            window(
                103,
                "Sample terminal",
                "Terminal",
                Rect::new(2100, 200, 800, 500),
            ),
        ],
        ..SourceList::default()
    }
}

impl FakeHandle {
    pub fn set_sources(&self, sources: SourceList) {
        let mut state = lock(&self.shared);
        for session in state.sessions.values_mut() {
            if let Some(SourceInfo::Window(window)) = sources.find(session.key.target) {
                session.title = Some(window.title);
            }
        }
        state.sources = sources;
    }

    /// Makes the backend know the desktop itself, with the free part of
    /// each monitor, like the real backends do. Without it the engine
    /// works from the monitors of the source list.
    pub fn set_desktop_layout(&self, layout: Option<DesktopLayout>) {
        lock(&self.shared).layout = layout;
    }

    /// Makes the system refuse to capture `target`, although it is listed.
    pub fn refuse(&self, target: CaptureTarget) {
        lock(&self.shared).refused.insert(target);
    }

    /// Makes captures of `target` deliver frames of `size` instead of the
    /// size the source is listed with, like a window whose listed bounds
    /// include an invisible border.
    pub fn set_captured_size(&self, target: CaptureTarget, size: Size) {
        lock(&self.shared).captured_sizes.insert(target, size);
    }

    /// Makes every session started from now on end at once for `reason`,
    /// like a graphics device that keeps failing. `None` switches it off.
    pub fn end_new_sessions(&self, reason: Option<SessionEndReason>) {
        lock(&self.shared).new_sessions_end = reason;
    }

    pub fn set_permission(&self, permission: PermissionState) {
        lock(&self.shared).permission = permission;
    }

    /// Whether the user has allowed input to other applications.
    pub fn set_input_permission(&self, permission: PermissionState) {
        lock(&self.shared).input_permission = permission;
    }

    pub fn set_capabilities(&self, capabilities: BackendCapabilities) {
        lock(&self.shared).capabilities = capabilities;
    }

    /// How many released windows the backend keeps for reuse. Windows already
    /// in the pool are dropped.
    pub fn set_pool_capacity(&self, capacity: usize) {
        let mut state = lock(&self.shared);
        let dropped = state.pool.len() as u64;
        state.stats.surfaces_destroyed += dropped;
        state.pool = SurfacePool::new(capacity);
    }

    /// Makes the next `call` fail with `error`. Several failures queue up.
    pub fn fail_next(&self, call: FakeCall, error: BackendError) {
        self.fail_after(call, 0, error);
    }

    /// Like [`Self::fail_next`], after `calls` that go well.
    pub fn fail_after(&self, call: FakeCall, calls: usize, error: BackendError) {
        let mut state = lock(&self.shared);
        let queue = state.failures.entry(call).or_default();
        queue.extend(std::iter::repeat_n(None, calls));
        queue.push_back(Some(error));
    }

    /// Makes the next `call` panic.
    pub fn panic_next(&self, call: FakeCall) {
        lock(&self.shared).panics.insert(call);
    }

    pub fn stats(&self) -> FakeStats {
        let state = lock(&self.shared);
        FakeStats {
            live_sessions: state.sessions.len(),
            live_surfaces: state.surfaces.len(),
            pooled_surfaces: state.pool.len(),
            ..state.stats
        }
    }

    /// The running sessions, oldest first.
    pub fn sessions(&self) -> Vec<FakeSessionView> {
        let state = lock(&self.shared);
        state
            .sessions
            .iter()
            .map(|(id, session)| FakeSessionView {
                id: *id,
                key: session.key,
                tuning: session.tuning,
                connected: state
                    .surfaces
                    .values()
                    .filter(|surface| surface.session == Some(*id))
                    .map(|surface| surface.overlay)
                    .collect(),
                frames_captured: session.frames_captured,
            })
            .collect()
    }

    /// The one running session that captures `target`.
    pub fn session_for(&self, target: CaptureTarget) -> Option<FakeSessionView> {
        let mut matching = self
            .sessions()
            .into_iter()
            .filter(|session| session.key.target == target);
        let first = matching.next();
        first.filter(|_| matching.next().is_none())
    }

    pub fn surface(&self, overlay: OverlayId) -> Option<FakeSurfaceView> {
        let state = lock(&self.shared);
        state
            .surfaces
            .iter()
            .find(|(_, surface)| surface.overlay == overlay)
            .map(|(native_window, surface)| FakeSurfaceView {
                spec: surface.spec,
                session: surface.session,
                frames_presented: surface.frames_presented,
                native_window: *native_window,
                applied_while_on: surface.applied_while_on.clone(),
            })
    }

    /// Plays the system delivering one changed frame of `session` at `now`.
    /// A session nobody demands frames from captures nothing. Otherwise every
    /// connected overlay that is visible, not frozen and due by its own
    /// refresh rate draws it. Returns how many overlays drew.
    pub fn deliver_frame(&self, session: SessionId, now: Duration) -> usize {
        let mut state = lock(&self.shared);
        let Some(source) = state.sessions.get_mut(&session) else {
            return 0;
        };
        if source.ended.is_some() || source.tuning.demand.is_none() {
            return 0;
        }
        source.frames_captured += 1;
        let mut drawn = 0;
        for surface in state.surfaces.values_mut() {
            if surface.session == Some(session)
                && surface.spec.visible
                && !surface.spec.frozen
                && surface.pacer.admit(now)
            {
                surface.frames_presented += 1;
                drawn += 1;
            }
        }
        drawn
    }

    /// Delivers frames of `session` every `every`, from `from` until `until`.
    pub fn deliver_frames(
        &self,
        session: SessionId,
        from: Duration,
        until: Duration,
        every: Duration,
    ) {
        let mut now = from;
        while now < until {
            self.deliver_frame(session, now);
            now += every;
        }
    }

    /// Plays the system ending a session, and reports it like a real backend.
    pub fn end_session(&self, session: SessionId, reason: SessionEndReason) -> BackendEvent {
        let event = self.end_session_silently(session, reason);
        self.emit(event);
        event
    }

    /// Ends a session without sending the event yet: the moment in which a
    /// real backend's event is still waiting to be handled. Returns the event
    /// for the test to deliver when it likes.
    pub fn end_session_silently(
        &self,
        session: SessionId,
        reason: SessionEndReason,
    ) -> BackendEvent {
        if let Some(source) = lock(&self.shared).sessions.get_mut(&session) {
            source.ended.get_or_insert(reason);
        }
        BackendEvent::SessionEnded { session, reason }
    }

    /// Sends any event to the sink the backend was created with.
    pub fn emit(&self, event: BackendEvent) {
        let sink = lock(&self.shared).sink.clone();
        sink.send(event);
    }
}

impl CaptureBackend for FakeBackend {
    type Session = FakeSession;
    type Surface = FakeSurface;

    fn capabilities(&self) -> BackendCapabilities {
        lock(&self.shared).capabilities
    }

    fn permission(&self) -> PermissionState {
        lock(&self.shared).permission
    }

    fn request_permission(&mut self) -> PermissionState {
        lock(&self.shared).permission
    }

    fn input_permission(&self) -> PermissionState {
        lock(&self.shared).input_permission
    }

    fn desktop_layout(&mut self) -> Option<DesktopLayout> {
        lock(&self.shared).layout.clone()
    }

    fn list_sources(&mut self) -> Result<SourceList, BackendError> {
        let mut state = lock(&self.shared);
        state.check_permission()?;
        state.fail(FakeCall::ListSources)?;
        Ok(state.sources.clone())
    }

    fn source_info(&mut self, target: CaptureTarget) -> Result<SourceInfo, BackendError> {
        let state = lock(&self.shared);
        state.check_permission()?;
        state
            .sources
            .find(target)
            .ok_or(BackendError::SourceNotFound)
    }

    fn start_session(
        &mut self,
        id: SessionId,
        key: &SessionKey,
        tuning: &SessionTuning,
    ) -> Result<FakeSession, BackendError> {
        let mut state = lock(&self.shared);
        state.check_permission()?;
        state.fail(FakeCall::StartSession)?;
        let source = state
            .sources
            .find(key.target)
            .ok_or(BackendError::SourceNotFound)?;
        if state.refused.contains(&key.target) {
            return Err(BackendError::SourceRefused);
        }
        state.stats.sessions_started += 1;
        let ended = state.new_sessions_end;
        state.sessions.insert(
            id,
            SessionState {
                key: *key,
                tuning: *tuning,
                ended,
                frames_captured: 0,
                title: match &source {
                    SourceInfo::Window(window) => Some(window.title.clone()),
                    SourceInfo::Monitor(_) => None,
                },
            },
        );
        let source_size = state
            .captured_sizes
            .get(&key.target)
            .copied()
            .unwrap_or(source.size());
        Ok(FakeSession {
            id,
            source_size,
            shared: Arc::clone(&self.shared),
        })
    }

    fn stop_session(&mut self, session: FakeSession) {
        let mut state = lock(&self.shared);
        state.sessions.remove(&session.id);
        for surface in state.surfaces.values_mut() {
            if surface.session == Some(session.id) {
                surface.session = None;
            }
        }
    }

    fn create_surface(
        &mut self,
        overlay: OverlayId,
        spec: &SurfaceSpec,
    ) -> Result<FakeSurface, BackendError> {
        let mut state = lock(&self.shared);
        state.fail(FakeCall::CreateSurface)?;
        let native_window = match state.pool.take() {
            Some(pooled) => pooled,
            None => {
                state.stats.surfaces_built += 1;
                state.stats.surfaces_built as u32
            }
        };
        state.surfaces.insert(
            native_window,
            SurfaceState {
                overlay,
                spec: *spec,
                session: None,
                pacer: FramePacer::new(spec.refresh_rate),
                frames_presented: 0,
                applied_while_on: Vec::new(),
            },
        );
        Ok(FakeSurface {
            native_window,
            shared: Arc::clone(&self.shared),
        })
    }

    fn release_surface(&mut self, surface: FakeSurface) {
        let mut state = lock(&self.shared);
        if state.surfaces.remove(&surface.native_window).is_some()
            && state.pool.put(surface.native_window).is_some()
        {
            state.stats.surfaces_destroyed += 1;
        }
    }

    fn connect(
        &mut self,
        session: &mut FakeSession,
        surface: &mut FakeSurface,
    ) -> Result<(), BackendError> {
        let mut state = lock(&self.shared);
        if let Err(error) = state.fail(FakeCall::Connect) {
            if let Some(surface) = state.surfaces.get_mut(&surface.native_window) {
                surface.session = None;
            }
            return Err(error);
        }
        let ended = state
            .sessions
            .get(&session.id)
            .is_none_or(|source| source.ended.is_some());
        let Some(surface) = state.surfaces.get_mut(&surface.native_window) else {
            return Err(BackendError::Failed("the surface was released".into()));
        };
        if ended {
            surface.session = None;
            return Err(BackendError::Failed("the session has ended".into()));
        }
        assert!(
            surface.session.is_none(),
            "the engine connected a surface that is still connected"
        );
        surface.session = Some(session.id);
        surface.pacer.reset();
        Ok(())
    }

    fn disconnect(&mut self, session: &mut FakeSession, surface: &mut FakeSurface) {
        let mut state = lock(&self.shared);
        let _ = state.fail(FakeCall::Disconnect);
        if let Some(surface) = state.surfaces.get_mut(&surface.native_window)
            && surface.session == Some(session.id)
        {
            surface.session = None;
        }
    }
}

impl CaptureSession for FakeSession {
    fn source_size(&self) -> Size {
        self.source_size
    }

    fn tune(&mut self, tuning: &SessionTuning) -> Result<(), BackendError> {
        let mut state = lock(&self.shared);
        state.fail(FakeCall::Tune)?;
        if let Some(session) = state.sessions.get_mut(&self.id) {
            session.tuning = *tuning;
        }
        Ok(())
    }

    fn ended(&self) -> Option<SessionEndReason> {
        lock(&self.shared)
            .sessions
            .get(&self.id)
            .and_then(|session| session.ended)
    }

    fn source_title(&self) -> Option<SensitiveText> {
        lock(&self.shared)
            .sessions
            .get(&self.id)
            .and_then(|session| session.title.clone())
    }
}

impl OverlaySurface for FakeSurface {
    fn apply(&mut self, spec: &SurfaceSpec) -> Result<(), BackendError> {
        let mut state = lock(&self.shared);
        state.fail(FakeCall::Apply)?;
        if let Some(surface) = state.surfaces.get_mut(&self.native_window) {
            // Showing or unfreezing draws the next frame at once.
            if (spec.visible && !surface.spec.visible) || (!spec.frozen && surface.spec.frozen) {
                surface.pacer.reset();
            }
            surface.pacer.set_rate(spec.refresh_rate);
            surface.spec = *spec;
            surface.applied_while_on.push(surface.session);
        }
        Ok(())
    }
}
