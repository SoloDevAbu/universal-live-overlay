//! The meeting point of one capture and the overlays that show it.
//!
//! A [`Hub`] belongs to one capture session. Frames arrive on the capture's
//! own thread, which decides for every connected overlay whether it wants
//! this frame and hands it to the overlay's own queue to be drawn. The
//! engine's worker threads connect and disconnect overlays and change what
//! they want. One lock guards both sides. It is never held while a frame is
//! drawn or while waiting for another thread, so an overlay the system is
//! slow to give a drawable (a covered window, a sleeping display) holds up
//! neither the capture nor the other overlays of its source.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use block2::RcBlock;
use dispatch2::{
    _dispatch_source_type_timer, DispatchObject, DispatchQoS, DispatchQueue, DispatchQueueAttr,
    DispatchRetained, DispatchSource, DispatchTime, GlobalQueueIdentifier,
};
use ulo_core::engine::{
    AdaptiveRate, BackendEvent, CaptureTarget, EventSink, FramePacer, IDLE_STEPS, OverlayStyle,
    SensitiveText, SessionEndReason, SessionId, SessionTuning,
};
use ulo_core::view::ViewSpec;
use ulo_core::{Rect, RefreshRate, Size};

use crate::activity::ActivityGauge;
use crate::capture::{StreamControl, StreamSettings};
use crate::desktop::{self, Desktop};
use crate::frame::{Frame, host_time_now};
use crate::overlay::{OverlayPresenter, PresentOutcome};
use crate::renderer::DrawParams;
use crate::stats::PresenterStats;

/// How often a session looks, while samples arrive, whether its source
/// still exists and how large it is.
const SOURCE_CHECK_INTERVAL: Duration = Duration::from_millis(250);

/// How often a session that is being watched looks for its source when no
/// sample arrives. ScreenCaptureKit says nothing when a captured window is
/// closed: the stream just falls silent, exactly as it does for a window
/// that stands still. The timer may be late by half the interval, so the
/// system can fire it together with other work.
const WATCH_INTERVAL: Duration = Duration::from_secs(1);
/// The same for a window nobody watches at the moment. It is still looked
/// for: when it is closed and opened again unnoticed, the new window would
/// later look like a double that was there all along.
const WATCH_INTERVAL_UNSEEN: Duration = Duration::from_secs(5);

/// Time between frames while no overlay wants any. ScreenCaptureKit cannot
/// pause a stream without ending it, so it is slowed until it costs next to
/// nothing; the rare frame keeps the picture a returning overlay starts
/// with reasonably fresh.
const NO_DEMAND_INTERVAL: Duration = Duration::from_secs(5);

/// How many frozen overlays of one session keep the frame they stopped on,
/// to draw it again when their size or look changes. A kept frame is one of
/// the few surfaces the capture cycles through, and a capture left with too
/// few of them stalls. A frozen overlay beyond this number keeps its
/// picture as it is until it runs again.
const MAX_STILLS: usize = 2;

/// What a session captures, for the checks a hub makes by itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SourceRef {
    Display(u32),
    Window(u32),
    /// Generated frames. Nothing to check.
    Synthetic,
}

/// The source of a session as it is when the session starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SourceSpec {
    pub source: SourceRef,
    /// The same as the engine names it.
    pub target: CaptureTarget,
    /// In pixels.
    pub size: Size,
    /// Pixels per point of a window source. A window dragged to a display
    /// of another scale keeps it, so its size in pixels, and every crop
    /// given in them, stays what it was. 1.0 for anything else.
    pub window_scale: f64,
    pub show_cursor: bool,
}

/// What one overlay currently wants drawn. Written by the engine's thread
/// when a description is applied, read by the capture thread for each frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct View {
    pub visible: bool,
    pub frozen: bool,
    /// In source pixels.
    pub crop: Option<Rect>,
    pub rate: RefreshRate,
    /// Fit, magnification and pan.
    pub fit: ViewSpec,
    /// Corners, border and background.
    pub style: OverlayStyle,
    /// Scale of the display the overlay is on.
    pub scale_percent: u32,
}

impl View {
    fn wants_frames(&self) -> bool {
        self.visible && !self.frozen
    }
}

/// A slow timer that asks a hub to look for its source. Stops when dropped.
struct Watch {
    timer: DispatchRetained<DispatchSource>,
    interval: Duration,
}

impl Watch {
    fn start(hub: Weak<Hub>, interval: Duration) -> Self {
        let queue = DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(
            DispatchQoS::Utility,
        ));
        // SAFETY: the timer source type takes no handle, and a mask of 0
        // makes an ordinary timer the system may coalesce.
        let timer = unsafe {
            DispatchSource::new(
                (&raw const _dispatch_source_type_timer).cast_mut(),
                0,
                0,
                Some(&queue),
            )
        };
        let handler = RcBlock::new(move || {
            if let Some(hub) = hub.upgrade() {
                hub.watch();
            }
        });
        // SAFETY: libdispatch copies the block, which captures only a weak
        // reference that may be used from any thread.
        unsafe { timer.set_event_handler_with_block(RcBlock::as_ptr(&handler)) };
        timer.set_timer(
            DispatchTime::NOW,
            interval.as_nanos() as u64,
            interval.as_nanos() as u64 / 2,
        );
        timer.activate();
        Self { timer, interval }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // Does not wait for a handler that is running, so it is safe to
        // drop from inside the handler too.
        self.timer.cancel();
    }
}

pub(crate) type SharedView = Arc<Mutex<View>>;

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // Everything behind these locks is plain state that stays usable after
    // a panic elsewhere.
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The way into one overlay: its presenter and the queue it draws on.
///
/// Every overlay draws on a serial queue of its own. A frame is handed over
/// without waiting, and a frame that arrives while the overlay is still busy
/// with the one before is dropped, never queued.
#[derive(Clone)]
pub(crate) struct Outlet {
    presenter: Arc<Mutex<OverlayPresenter>>,
    stats: Arc<PresenterStats>,
    queue: DispatchRetained<DispatchQueue>,
    busy: Arc<AtomicBool>,
    /// The [`frame_mark`] of the frame the overlay shows, 0 for none. Set
    /// only once a frame really went to the GPU: a frame that was handed
    /// over can still be dropped, by the backoff after a slow drawable or
    /// because the display is behind.
    shown: Arc<AtomicU64>,
}

/// Tells one frame of a session from another: its capture time.
fn frame_mark(frame: &Frame) -> u64 {
    frame.host_time().to_bits().max(1)
}

impl Outlet {
    pub(crate) fn new(presenter: OverlayPresenter) -> Self {
        // Drawing is work the user is watching.
        let interactive = DispatchQueue::global_queue(GlobalQueueIdentifier::QualityOfService(
            DispatchQoS::UserInteractive,
        ));
        Self {
            stats: presenter.stats().clone(),
            presenter: Arc::new(Mutex::new(presenter)),
            queue: DispatchQueue::new_with_target(
                "app.ulo.overlay",
                DispatchQueueAttr::SERIAL,
                Some(&interactive),
            ),
            busy: Arc::new(AtomicBool::new(false)),
            shown: Arc::new(AtomicU64::new(0)),
        }
    }

    pub(crate) fn stats(&self) -> &Arc<PresenterStats> {
        &self.stats
    }

    /// Hands a frame to the overlay's queue. Never waits. A frame that is
    /// not `forced` is dropped while an earlier one is still being drawn; a
    /// forced one always gets its turn.
    fn submit(&self, frame: Frame, params: DrawParams, forced: bool) {
        if self.busy.swap(true, Ordering::AcqRel) && !forced {
            self.stats.frame_received();
            self.stats.frame_dropped();
            return;
        }
        let (presenter, busy, shown) = (
            self.presenter.clone(),
            self.busy.clone(),
            self.shown.clone(),
        );
        self.queue.exec_async(move || {
            {
                let mut presenter = lock(&presenter);
                presenter.set_params(params);
                if presenter.present(&frame) == PresentOutcome::Presented {
                    shown.store(frame_mark(&frame), Ordering::Release);
                }
            }
            busy.store(false, Ordering::Release);
        });
    }

    /// Whether the overlay shows `frame`.
    fn shows(&self, frame: &Frame) -> bool {
        self.shown.load(Ordering::Acquire) == frame_mark(frame)
    }

    /// Replaces what the overlay shows with an empty picture, on its own
    /// queue, after everything handed over before. Waits for it, up to
    /// about a second and a half when the system gives no drawable. Returns
    /// whether the overlay is empty now.
    pub(crate) fn clear(&self) -> bool {
        let mut emptied = false;
        self.queue.exec_sync(|| {
            emptied = lock(&self.presenter).present_blank();
        });
        self.shown.store(0, Ordering::Release);
        emptied
    }

    /// Waits until every frame handed over so far has been dealt with. Call
    /// it after disconnecting, before the overlay is given something else to
    /// show or is put away. Not while holding a hub's lock.
    pub(crate) fn drain(&self) {
        self.queue.exec_sync(|| {});
    }

    /// Drains, then lets go of the source surfaces the overlay remembers.
    /// Whatever it shows now is no frame of a session it will meet again.
    pub(crate) fn forget_source(&self) {
        self.drain();
        lock(&self.presenter).forget_source();
        self.shown.store(0, Ordering::Release);
    }
}

struct Connection {
    /// Names the surface among the connections of this hub.
    key: u64,
    outlet: Outlet,
    view: SharedView,
    pacer: FramePacer,
    /// The frame a frozen overlay stopped on, see [`MAX_STILLS`].
    still: Option<Frame>,
}

impl Connection {
    /// Draws `frame` if the overlay wants one now. `forced` skips the pacing,
    /// for a picture that is shown out of turn: the first after connecting,
    /// or after the overlay changed.
    fn draw(&mut self, frame: &Frame, source_size: Size, now: Duration, forced: bool) {
        let view = *lock(&self.view);
        if !view.wants_frames() {
            return;
        }
        // An overlay that runs again has no use for the frame it stopped on.
        self.still = None;
        self.pacer.set_rate(view.rate);
        if forced {
            self.pacer.reset();
        }
        if !self.pacer.admit(now) {
            return;
        }
        self.outlet.submit(
            frame.clone(),
            draw_params(&view, source_size, frame),
            forced,
        );
    }

    /// Draws the frame a frozen overlay stopped on again, as the overlay
    /// looks now. `may_keep` says that the overlay stops right now and the
    /// session does not keep too many frames already: `newest`, the newest
    /// frame of the session, is then the one it stops on. An overlay
    /// without such a frame keeps the picture it has; a frame that came
    /// after it stopped is never shown in it.
    fn draw_still(
        &mut self,
        newest: Option<&Frame>,
        source_size: Size,
        may_keep: bool,
        forced: bool,
    ) {
        let view = *lock(&self.view);
        if !view.visible || !view.frozen {
            return;
        }
        if self.still.is_none() && may_keep {
            self.still = newest.cloned();
        }
        if let Some(still) = &self.still {
            self.outlet.submit(
                still.clone(),
                draw_params(&view, source_size, still),
                forced,
            );
        }
    }

    /// Whether the overlay wants frames and does not show `frame`: its
    /// pacer held the frame back, it was busy when the frame came, or the
    /// system gave it no drawable. When the source goes still, such an
    /// overlay is given the frame again, so none rests on a picture its
    /// source has left.
    fn is_behind(&self, frame: &Frame) -> bool {
        !self.outlet.shows(frame) && lock(&self.view).wants_frames()
    }
}

/// How `frame` is drawn for an overlay that wants `view`.
fn draw_params(view: &View, source_size: Size, frame: &Frame) -> DrawParams {
    DrawParams {
        crop: view
            .crop
            .and_then(|crop| crop_in_frame(crop, source_size, frame.size())),
        view: view.fit,
        style: view.style,
        scale_percent: view.scale_percent,
    }
}

/// A crop in source pixels as pixels of a frame that shows the whole source,
/// possibly at another size (a capture at reduced resolution, or a source
/// that has just changed size). `None` when no part of the crop is inside
/// the frame, which happens when a source shrinks to less than where the
/// crop began: the whole frame is then shown instead of nothing.
pub(crate) fn crop_in_frame(crop: Rect, source: Size, frame: Size) -> Option<Rect> {
    let whole = Rect::new(0, 0, frame.width, frame.height);
    if source == frame || source.is_empty() {
        return crop.clamped_to(whole);
    }
    let scale = |value: i64, from: u32, to: u32| value * i64::from(to) / i64::from(from);
    let left = scale(i64::from(crop.x.max(0)), source.width, frame.width);
    let top = scale(i64::from(crop.y.max(0)), source.height, frame.height);
    let right = scale(crop.right().max(0), source.width, frame.width);
    let bottom = scale(crop.bottom().max(0), source.height, frame.height);
    Rect::new(
        left.min(i64::from(i32::MAX)) as i32,
        top.min(i64::from(i32::MAX)) as i32,
        (right - left).clamp(1, i64::from(u32::MAX)) as u32,
        (bottom - top).clamp(1, i64::from(u32::MAX)) as u32,
    )
    .clamped_to(whole)
}

/// A size reduced to `percent` of itself, never to nothing.
pub(crate) fn scaled(size: Size, percent: u8) -> Size {
    let percent = u64::from(percent.clamp(1, 100));
    let scale = |side: u32| ((u64::from(side) * percent / 100).max(1)) as u32;
    Size::new(scale(size.width), scale(size.height))
}

struct State {
    /// Set when the session is stopped. Nothing is drawn after that.
    closed: bool,
    connections: Vec<Connection>,
    /// The newest frame, kept so that an overlay joining a still source, or
    /// one that was just shown or resized, has a picture at once.
    last_frame: Option<Frame>,
    source_size: Size,
    /// What a captured window was called when it was last looked at.
    title: Option<SensitiveText>,
    /// See [`SourceSpec::window_scale`].
    window_scale: f64,
    show_cursor: bool,
    tuning: SessionTuning,
    adaptive: AdaptiveRate,
    /// Whether this session currently holds the app's live activity.
    active: bool,
    /// The settings the stream was last asked to run with.
    requested: StreamSettings,
    control: Option<StreamControl>,
    /// Set when the stream refused its last settings. They are sent again
    /// with the next look at the source.
    refused: Arc<AtomicBool>,
    last_source_check: Duration,
    /// Looks for the source from time to time, see [`Hub::sync_watch`].
    watch: Option<Watch>,
}

impl State {
    fn settings(&self) -> StreamSettings {
        StreamSettings {
            frame_size: scaled(self.source_size, self.tuning.resolution_scale_percent),
            frame_interval: self
                .tuning
                .demand
                .map_or(NO_DEMAND_INTERVAL, RefreshRate::frame_interval),
            show_cursor: self.show_cursor,
        }
    }

    /// Brings the running stream in line with the current tuning and
    /// source size. Before the stream exists nothing is sent, and nothing
    /// counts as requested: [`Hub::set_control`] catches up.
    fn reconfigure(&mut self) {
        let settings = self.settings();
        let refused = self.refused.swap(false, Ordering::AcqRel);
        if settings == self.requested && !refused {
            return;
        }
        let Some(control) = &self.control else {
            return;
        };
        self.requested = settings;
        let flag = self.refused.clone();
        control.reconfigure(&settings, move || flag.store(true, Ordering::Release));
    }
}

/// See the [module documentation](self).
pub(crate) struct Hub {
    id: SessionId,
    source: SourceRef,
    target: CaptureTarget,
    events: EventSink,
    gauge: Arc<ActivityGauge>,
    /// The hub itself, for the watch timer.
    me: Weak<Hub>,
    /// 0 while the capture runs, otherwise why it ended. Separate from the
    /// lock so that asking never waits for a frame being drawn.
    ended: AtomicU8,
    state: Mutex<State>,
}

impl std::fmt::Debug for Hub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Hub")
            .field("id", &self.id)
            .field("source", &self.source)
            .finish_non_exhaustive()
    }
}

const fn reason_code(reason: SessionEndReason) -> u8 {
    match reason {
        SessionEndReason::SourceClosed => 1,
        SessionEndReason::StoppedBySystem => 2,
        SessionEndReason::DeviceLost => 3,
        SessionEndReason::Failed => 4,
        // Only the engine says this, about an overlay without a session.
        SessionEndReason::NotRestored => 4,
    }
}

fn now() -> Duration {
    Duration::from_secs_f64(host_time_now().max(0.0))
}

impl Hub {
    pub(crate) fn new(
        id: SessionId,
        spec: SourceSpec,
        tuning: SessionTuning,
        events: EventSink,
        gauge: Arc<ActivityGauge>,
    ) -> Arc<Self> {
        let SourceSpec {
            source,
            target,
            size: source_size,
            window_scale,
            show_cursor,
        } = spec;
        let mut state = State {
            closed: false,
            connections: Vec::new(),
            last_frame: None,
            source_size,
            title: None,
            window_scale,
            show_cursor,
            tuning,
            adaptive: AdaptiveRate::new(tuning.demand.unwrap_or_default(), tuning.adaptive),
            active: false,
            requested: StreamSettings {
                frame_size: source_size,
                frame_interval: NO_DEMAND_INTERVAL,
                show_cursor,
            },
            control: None,
            refused: Arc::new(AtomicBool::new(false)),
            last_source_check: now(),
            watch: None,
        };
        state.requested = state.settings();
        let hub = Arc::new_cyclic(|me| Self {
            id,
            source,
            target,
            events,
            gauge,
            me: me.clone(),
            ended: AtomicU8::new(0),
            state: Mutex::new(state),
        });
        {
            let mut state = lock(&hub.state);
            hub.set_active(&mut state, tuning.demand.is_some());
            hub.sync_watch(&mut state);
        }
        hub
    }

    /// The settings the stream has to start with.
    pub(crate) fn settings(&self) -> StreamSettings {
        lock(&self.state).settings()
    }

    /// Gives the hub the means to change the running stream, which was
    /// started with `started`. Whatever changed while the stream was
    /// starting (a new demand, a source that was just resized) is sent now.
    pub(crate) fn set_control(&self, control: StreamControl, started: StreamSettings) {
        let mut state = lock(&self.state);
        if state.closed {
            return;
        }
        state.control = Some(control);
        state.requested = started;
        state.reconfigure();
    }

    pub(crate) fn ended(&self) -> Option<SessionEndReason> {
        match self.ended.load(Ordering::Acquire) {
            0 => None,
            1 => Some(SessionEndReason::SourceClosed),
            2 => Some(SessionEndReason::StoppedBySystem),
            3 => Some(SessionEndReason::DeviceLost),
            _ => Some(SessionEndReason::Failed),
        }
    }

    /// What the session captures and its size in pixels, while it runs: the
    /// source an interactive overlay gives its input to.
    pub(crate) fn input_source(&self) -> Option<(CaptureTarget, Size)> {
        if self.ended().is_some() {
            return None;
        }
        let state = lock(&self.state);
        (!state.closed).then_some((self.target, state.source_size))
    }

    /// What the captured window was called when it was last looked at.
    pub(crate) fn source_title(&self) -> Option<SensitiveText> {
        lock(&self.state).title.clone()
    }

    fn set_active(&self, state: &mut State, active: bool) {
        if state.active == active {
            return;
        }
        state.active = active;
        if active {
            self.gauge.acquire();
        } else {
            self.gauge.release();
        }
    }

    /// Starts or stops the watch timer: it runs while the capture is alive
    /// and has a source that can go away. While nobody watches, a display is
    /// not looked for until the moment a demand returns, and a window rarely.
    fn sync_watch(&self, state: &mut State) {
        let interval = match (self.source, state.tuning.demand) {
            _ if state.closed || self.ended().is_some() => None,
            (SourceRef::Synthetic, _) | (SourceRef::Display(_), None) => None,
            (SourceRef::Window(_), None) => Some(WATCH_INTERVAL_UNSEEN),
            (_, Some(_)) => Some(WATCH_INTERVAL),
        };
        if interval != state.watch.as_ref().map(|watch| watch.interval) {
            state.watch = interval.map(|interval| Watch::start(self.me.clone(), interval));
        }
    }

    /// The watch timer fired.
    fn watch(&self) {
        let mut state = lock(&self.state);
        if state.closed || self.ended().is_some() {
            return;
        }
        let now = now();
        state.last_source_check = now;
        self.look_at_source(&mut state);
        self.catch_up(&mut state, now);
    }

    /// Gives the newest frame to every overlay that wants frames and has
    /// not had it, as far as each one's pacing allows. Called when no new
    /// frame is coming, so an overlay slower than its source ends on the
    /// same picture as the source.
    fn catch_up(&self, state: &mut State, now: Duration) {
        if state.tuning.demand.is_none() || self.ended().is_some() {
            return;
        }
        let Some(frame) = state.last_frame.clone() else {
            return;
        };
        let source_size = state.source_size;
        for connection in &mut state.connections {
            if connection.is_behind(&frame) {
                connection.draw(&frame, source_size, now, false);
            }
        }
    }

    /// Records the end of the capture and reports it, once.
    fn end(&self, state: &mut State, reason: SessionEndReason) {
        if self
            .ended
            .compare_exchange(0, reason_code(reason), Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        self.set_active(state, false);
        self.sync_watch(state);
        self.events.send(BackendEvent::SessionEnded {
            session: self.id,
            reason,
        });
    }

    /// A new frame from the capture. Runs on the capture's thread.
    pub(crate) fn frame(&self, frame: Frame) {
        let now = Duration::from_secs_f64(frame.host_time().max(0.0));
        let mut state = lock(&self.state);
        if state.closed || self.ended().is_some() {
            return;
        }
        state.adaptive.note_change(now);
        state.last_frame = Some(frame.clone());
        self.check_source(&mut state, now);
        if state.tuning.demand.is_none() || self.ended().is_some() {
            return;
        }
        self.set_active(&mut state, true);
        let source_size = state.source_size;
        for connection in &mut state.connections {
            connection.draw(&frame, source_size, now, false);
        }
    }

    /// The capture reports that its source has not changed. Runs on the
    /// capture's thread.
    pub(crate) fn idle(&self) {
        let now = now();
        let mut state = lock(&self.state);
        if state.closed || self.ended().is_some() {
            return;
        }
        self.check_source(&mut state, now);
        self.catch_up(&mut state, now);
        // A source that has been still for the longest step of the adaptive
        // slowdown no longer needs the system kept at full attention. The
        // first new frame takes the activity back.
        let floor = IDLE_STEPS[IDLE_STEPS.len() - 1].1;
        if state.active && state.tuning.adaptive && state.adaptive.fps(now) <= floor {
            self.set_active(&mut state, false);
        }
    }

    /// The system ended the capture, with ScreenCaptureKit's error code.
    pub(crate) fn stopped(&self, code: isize) {
        let gone = match self.source {
            SourceRef::Display(id) => !desktop::display_is_connected(id),
            SourceRef::Window(id) => desktop::window_bounds(id).is_none(),
            SourceRef::Synthetic => false,
        };
        let reason = if gone {
            SessionEndReason::SourceClosed
        } else {
            reason_for_stop(code)
        };
        let mut state = lock(&self.state);
        if !state.closed {
            self.end(&mut state, reason);
        }
    }

    /// Looks, at most every [`SOURCE_CHECK_INTERVAL`], whether the source
    /// still exists and whether its size changed.
    fn check_source(&self, state: &mut State, now: Duration) {
        if now.saturating_sub(state.last_source_check) < SOURCE_CHECK_INTERVAL {
            return;
        }
        state.last_source_check = now;
        self.look_at_source(state);
    }

    /// Ends the session when its source is gone, and follows its size.
    fn look_at_source(&self, state: &mut State) {
        // Settings the stream refused are sent again.
        state.reconfigure();
        let size = match self.source {
            SourceRef::Synthetic => return,
            SourceRef::Display(id) => {
                if !desktop::display_is_connected(id) {
                    return self.end(state, SessionEndReason::SourceClosed);
                }
                Desktop::current().display(id).map(|d| d.pixel_size())
            }
            SourceRef::Window(id) => {
                let Some((bounds, title)) = desktop::window_now(id) else {
                    return self.end(state, SessionEndReason::SourceClosed);
                };
                if title.is_some() {
                    state.title = title;
                }
                let scale = state.window_scale;
                Some(Size::new(
                    (bounds.width * scale).round().max(0.0) as u32,
                    (bounds.height * scale).round().max(0.0) as u32,
                ))
            }
        };
        let Some(size) = size.filter(|size| !size.is_empty()) else {
            return;
        };
        if size != state.source_size {
            state.source_size = size;
            state.reconfigure();
            self.events.send(BackendEvent::SourceResized {
                session: self.id,
                size,
            });
        }
    }

    /// Takes a new demand from the engine.
    pub(crate) fn tune(&self, tuning: SessionTuning) {
        let mut state = lock(&self.state);
        if state.closed || self.ended().is_some() {
            return;
        }
        let returning = state.tuning.demand.is_none() && tuning.demand.is_some();
        state.tuning = tuning;
        state
            .adaptive
            .configure(tuning.demand.unwrap_or_default(), tuning.adaptive);
        if returning {
            // Whatever stillness was measured while nobody watched is over.
            state.adaptive.note_change(now());
        }
        self.set_active(&mut state, tuning.demand.is_some());
        state.reconfigure();
        // With a returning demand the timer fires at once, so a source that
        // went away while nobody watched is noticed now.
        self.sync_watch(&mut state);
    }

    /// Starts showing this session in an overlay, with the newest frame at once.
    pub(crate) fn attach(&self, key: u64, outlet: Outlet, view: SharedView) {
        let mut state = lock(&self.state);
        if state.closed {
            return;
        }
        state.connections.retain(|connection| connection.key != key);
        let rate = lock(&view).rate;
        let mut connection = Connection {
            key,
            outlet,
            view,
            pacer: FramePacer::new(rate),
            still: None,
        };
        if let Some(frame) = state.last_frame.clone() {
            connection.draw(&frame, state.source_size, now(), true);
        }
        state.connections.push(connection);
    }

    /// Stops showing this session in an overlay. It keeps its last frame.
    /// A frame already handed to the overlay may still be drawn; the caller
    /// drains the overlay's [`Outlet`] before using it for something else.
    pub(crate) fn detach(&self, key: u64) {
        lock(&self.state)
            .connections
            .retain(|connection| connection.key != key);
    }

    /// Draws one overlay's picture again, after its description changed in
    /// a way the next frame alone would show too late or, with a still
    /// source, never: the newest frame for an overlay that runs, the frame
    /// it stopped on for a frozen one. `forced` gives the picture its turn
    /// even while an earlier one is being drawn; without it, it is dropped
    /// then, which suits a stream of changes such as a resize by hand.
    /// `stops` says that the overlay became frozen with this change, so
    /// that the newest frame is the one it stops on.
    pub(crate) fn refresh(&self, key: u64, forced: bool, stops: bool) {
        let mut state = lock(&self.state);
        if state.closed {
            return;
        }
        let ended = self.ended().is_some();
        let newest = state.last_frame.clone();
        let source_size = state.source_size;
        let stills = state
            .connections
            .iter()
            .filter(|connection| connection.still.is_some())
            .count();
        let Some(connection) = state.connections.iter_mut().find(|c| c.key == key) else {
            return;
        };
        connection.draw_still(
            newest.as_ref(),
            source_size,
            stops && stills < MAX_STILLS,
            forced,
        );
        if !ended && let Some(frame) = &newest {
            connection.draw(frame, source_size, now(), forced);
        }
    }

    /// Ends the hub's work for good: nothing is drawn any more, every
    /// overlay is let go with its last frame, and the stream and the kept
    /// frame are released.
    pub(crate) fn close(&self) {
        let mut state = lock(&self.state);
        state.closed = true;
        state.connections.clear();
        state.last_frame = None;
        state.control = None;
        self.set_active(&mut state, false);
        self.sync_watch(&mut state);
    }

    #[cfg(test)]
    fn connection_count(&self) -> usize {
        lock(&self.state).connections.len()
    }
}

/// What ScreenCaptureKit's error code says about why a stream stopped.
fn reason_for_stop(code: isize) -> SessionEndReason {
    match code {
        // No window list, no display list, no capture source.
        -3815..=-3813 => SessionEndReason::SourceClosed,
        // Declined by the user, stopped by the user.
        -3801 | -3817 => SessionEndReason::StoppedBySystem,
        // Among the rest is -3821, a stream the system interrupted: nobody
        // decided against the capture, so it may be started again.
        _ => SessionEndReason::Failed,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    fn tuning(demand: Option<RefreshRate>) -> SessionTuning {
        SessionTuning {
            demand,
            adaptive: true,
            resolution_scale_percent: 100,
        }
    }

    fn hub(
        demand: Option<RefreshRate>,
    ) -> (Arc<Hub>, Arc<ActivityGauge>, mpsc::Receiver<BackendEvent>) {
        let (sender, receiver) = mpsc::channel();
        let gauge = Arc::new(ActivityGauge::default());
        let hub = Hub::new(
            SessionId(7),
            SourceSpec {
                source: SourceRef::Synthetic,
                target: CaptureTarget::monitor(1),
                size: Size::new(1920, 1080),
                window_scale: 1.0,
                show_cursor: true,
            },
            tuning(demand),
            EventSink::new(move |event| {
                let _ = sender.send(event);
            }),
            gauge.clone(),
        );
        (hub, gauge, receiver)
    }

    #[test]
    fn a_crop_follows_the_frame_size() {
        let source = Size::new(1920, 1080);
        let crop = Rect::new(960, 540, 960, 540);
        assert_eq!(crop_in_frame(crop, source, source), Some(crop));
        assert_eq!(
            crop_in_frame(crop, source, Size::new(960, 540)),
            Some(Rect::new(480, 270, 480, 270))
        );
        // Never empty, whatever the rounding.
        assert_eq!(
            crop_in_frame(Rect::new(0, 0, 1, 1), source, Size::new(480, 270)),
            Some(Rect::new(0, 0, 1, 1))
        );
    }

    #[test]
    fn a_crop_the_source_no_longer_reaches_shows_the_whole_frame() {
        // The window was 2000 wide when the crop was chosen and is 1000 now.
        // The engine still names the old size until it has heard of the new one.
        let narrow = Size::new(1000, 800);
        let crop = Rect::new(1500, 100, 400, 300);
        assert_eq!(crop_in_frame(crop, narrow, narrow), None);
        // A crop that still reaches into the frame is cut to it.
        assert_eq!(
            crop_in_frame(Rect::new(900, 700, 400, 300), narrow, narrow),
            Some(Rect::new(900, 700, 100, 100))
        );
        // The same at another capture resolution.
        assert_eq!(crop_in_frame(crop, narrow, Size::new(500, 400)), None);
    }

    #[test]
    fn a_reduced_resolution_is_never_empty() {
        assert_eq!(scaled(Size::new(1920, 1080), 50), Size::new(960, 540));
        assert_eq!(scaled(Size::new(1920, 1080), 100), Size::new(1920, 1080));
        assert_eq!(scaled(Size::new(2, 2), 25), Size::new(1, 1));
        assert_eq!(scaled(Size::new(100, 100), 0), Size::new(1, 1));
    }

    #[test]
    fn the_stream_follows_demand_and_resolution() {
        let (hub, _, _) = hub(Some(RefreshRate::Fps60));
        assert_eq!(
            hub.settings(),
            StreamSettings {
                frame_size: Size::new(1920, 1080),
                frame_interval: RefreshRate::Fps60.frame_interval(),
                show_cursor: true,
            }
        );
        hub.tune(SessionTuning {
            demand: None,
            adaptive: true,
            resolution_scale_percent: 50,
        });
        assert_eq!(
            hub.settings(),
            StreamSettings {
                frame_size: Size::new(960, 540),
                frame_interval: NO_DEMAND_INTERVAL,
                show_cursor: true,
            }
        );
    }

    #[test]
    fn the_live_activity_is_held_only_while_there_is_demand() {
        let (hub, gauge, _) = hub(None);
        assert!(!gauge.held());
        hub.tune(tuning(Some(RefreshRate::Fps30)));
        assert!(gauge.held());
        hub.tune(tuning(None));
        assert!(!gauge.held());
        hub.tune(tuning(Some(RefreshRate::Fps30)));
        hub.close();
        assert!(!gauge.held());
        // A closed hub takes nothing back.
        hub.tune(tuning(Some(RefreshRate::Fps30)));
        assert!(!gauge.held());
    }

    #[test]
    fn the_end_is_reported_once_and_answers_at_once() {
        let (hub, gauge, events) = hub(Some(RefreshRate::Fps30));
        assert_eq!(hub.ended(), None);
        hub.stopped(-3817);
        hub.stopped(-3815);
        assert_eq!(hub.ended(), Some(SessionEndReason::StoppedBySystem));
        assert!(!gauge.held());
        assert_eq!(
            events.try_recv(),
            Ok(BackendEvent::SessionEnded {
                session: SessionId(7),
                reason: SessionEndReason::StoppedBySystem,
            })
        );
        assert!(events.try_recv().is_err());
        assert_eq!(hub.connection_count(), 0);
    }

    #[test]
    fn stop_codes_are_told_apart() {
        assert_eq!(reason_for_stop(-3815), SessionEndReason::SourceClosed);
        assert_eq!(reason_for_stop(-3801), SessionEndReason::StoppedBySystem);
        assert_eq!(reason_for_stop(-3817), SessionEndReason::StoppedBySystem);
        assert_eq!(reason_for_stop(-3821), SessionEndReason::Failed);
        assert_eq!(reason_for_stop(-3811), SessionEndReason::Failed);
    }
}
