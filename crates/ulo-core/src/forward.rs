//! Interactive mode: what the pointer does on an overlay, done to the source.
//!
//! The user turns interactive mode on for one overlay. From then on a press,
//! a move or a scroll on its picture goes to the matching point of the
//! source, while its edges and its floating controls work as always. This
//! module holds everything about that which is not specific to a system:
//!
//! - [`SourceMap`]: which pixel of the source is under a pixel of the
//!   overlay, through crop, fit, zoom and pan;
//! - [`Interaction`]: which of the pointer's actions the source gets, so
//!   that no button ever stays down in the source;
//! - [`Forwarder`]: the thread that hands them to the system through an
//!   [`InputInjector`], so a source that answers slowly never holds up the
//!   thread that moves and draws overlays.
//!
//! Input goes only where the user could have clicked themselves. An injector
//! refuses, with an [`InputRefusal`] to show, wherever the system protects a
//! window or a permission is missing. It never looks for a way around that.
//! The keyboard is not forwarded.

use std::collections::{BTreeMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::engine::{BackendEvent, CaptureTarget, EventSink, OverlayId, OverlayStyle};
use crate::geometry::{Point, Rect, Size};
use crate::interact::scaled;
use crate::view::{ViewLayout, ViewSpec, layout};

/// Shortest time between two moves handed to a source. Moves in between are
/// replaced by the newest one.
pub const MOVE_SPACING: Duration = Duration::from_millis(8);

/// How far the hand strays while it turns the wheel, in pixels of an overlay.
const HAND_DRIFT: u32 = 12;

/// A button of the mouse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PointerButton {
    Left,
    Right,
    Middle,
}

/// Something the pointer does to a source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerInput {
    /// The pointer moved, with or without a button held.
    Move,
    /// A button went down. `clicks` is 1 for a single click, 2 for the
    /// second press of a double click, and so on.
    Down { button: PointerButton, clicks: u8 },
    /// The button came up.
    Up { button: PointerButton },
    /// The wheel turned or the fingers moved on the touchpad. The unit is
    /// the system's own: the numbers are only handed back to the system
    /// they came from.
    Scroll { x: i32, y: i32 },
    /// The pointer is no longer over the source.
    Leave,
}

/// An input with the pixel of the source it happens at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceInput {
    /// In source pixels from the source's top-left corner.
    pub at: Point,
    pub input: PointerInput,
}

/// Why a source did not take an input. Shown to the user and logged, so it
/// says nothing about which window it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[ts(export)]
#[serde(rename_all = "camelCase")]
pub enum InputRefusal {
    /// The user has not allowed the app to send input to other applications.
    PermissionMissing,
    /// The application runs with administrator rights and this app does not.
    Elevated,
    /// The application does not answer.
    NotResponding,
    /// The point is on the window's frame or title bar, not its content.
    WindowFrame,
    /// The window is minimized or hidden.
    SourceHidden,
    /// The point is on one of this app's own windows.
    OwnWindow,
    /// The window is protected by its application or by the system.
    Protected,
    /// The window takes no input now, for example while it shows a dialog.
    Disabled,
    /// The application only takes input that comes from the real mouse.
    NotAccepted,
    /// Anything else.
    Failed,
}

/// Where the picture of a source is on an overlay, to find the source pixel
/// under the pointer. Built with the numbers the picture is drawn with (see
/// [`crate::look::draw_constants`]), so what is hit is what is seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceMap {
    source: Size,
    layout: ViewLayout,
    surface: Size,
    radius: u32,
    border: u32,
}

impl SourceMap {
    /// The map for a source of `source` pixels in an overlay of `surface`
    /// pixels on a monitor of `scale_percent`. `None` when no picture is
    /// drawn.
    pub fn new(
        source: Size,
        crop: Option<Rect>,
        surface: Size,
        view: &ViewSpec,
        style: &OverlayStyle,
        scale_percent: u32,
    ) -> Option<Self> {
        let whole = Rect::new(0, 0, source.width, source.height);
        let shown = match crop {
            Some(crop) => crop.clamped_to(whole)?,
            None => whole,
        };
        let layout = layout(shown, surface, view)?;
        let half = surface.width.min(surface.height) / 2;
        Some(Self {
            source,
            layout,
            surface,
            radius: scaled(u32::from(style.corner_radius), scale_percent).min(half),
            border: scaled(u32::from(style.border_width), scale_percent).min(half),
        })
    }

    /// How far apart two points can be on each axis, in source pixels, and
    /// still be one place to the user. For [`InputTarget::drift`].
    pub fn drift(&self) -> Size {
        let (source, dest) = (self.layout.source, self.layout.dest);
        let axis = |source: u32, dest: u32| {
            let drift = (u64::from(HAND_DRIFT) * u64::from(source)).div_ceil(dest.max(1).into());
            u32::try_from(drift).unwrap_or(u32::MAX)
        };
        Size::new(
            axis(source.width, dest.width),
            axis(source.height, dest.height),
        )
    }

    /// The source pixel shown at `local`, a pixel of the overlay from its
    /// top-left corner. `None` where the overlay shows none: beside the
    /// picture, on the border and outside a round corner.
    pub fn source_point(&self, local: Point) -> Option<Point> {
        (self.layout.dest.contains(local) && self.is_inside_look(local))
            .then(|| self.nearest_source_point(local))
    }

    /// The source pixel nearest to `local`, which may be anywhere. For a
    /// press that is dragged off the picture: the source sees the pointer
    /// stop at the edge of what is shown.
    pub fn nearest_source_point(&self, local: Point) -> Point {
        let axis = |local: i32, dest: i32, drawn: u32, source: i32, extent: u32| -> i32 {
            let drawn = i64::from(drawn);
            let along = (i64::from(local) - i64::from(dest)).clamp(0, drawn - 1);
            // The middle of the overlay's pixel, in source pixels.
            let offset = (along * 2 + 1) * i64::from(extent) / (drawn * 2);
            (i64::from(source) + offset) as i32
        };
        let (source, dest) = (self.layout.source, self.layout.dest);
        Point {
            x: axis(local.x, dest.x, dest.width, source.x, source.width),
            y: axis(local.y, dest.y, dest.height, source.y, source.height),
        }
    }

    /// Whether a pixel is inside the border and the rounded corners.
    fn is_inside_look(&self, local: Point) -> bool {
        let (x, y) = (i64::from(local.x), i64::from(local.y));
        let (width, height) = (
            i64::from(self.surface.width),
            i64::from(self.surface.height),
        );
        let border = i64::from(self.border);
        if x < border || y < border || x >= width - border || y >= height - border {
            return false;
        }
        // Distances in half pixels, from the pixel's middle to the middle
        // of the corner's circle. Not positive: beside the corner.
        let radius = i64::from(self.radius) * 2;
        let into_corner = |at: i64, extent: i64| -> i64 {
            let middle = at * 2 + 1;
            (radius - middle).max(middle - (extent * 2 - radius))
        };
        let (dx, dy) = (into_corner(x, width), into_corner(y, height));
        let inner = (radius - border * 2).max(0);
        dx <= 0 || dy <= 0 || dx * dx + dy * dy <= inner * inner
    }
}

/// What the source knows of the pointer through one overlay.
///
/// It keeps two promises. Every press the source is told of is followed by
/// exactly one release, whatever happens to the overlay in between. And a
/// press that began on the picture stays the source's until its release,
/// also when the pointer leaves the overlay. The whole press is counted in
/// the source's pixels as they were at its beginning (see
/// [`Interaction::source_size`]): where it resizes the source, the pointer
/// would otherwise be somewhere else on it with every new size, and the
/// source would go on resizing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Interaction {
    held: Vec<PointerButton>,
    /// The size of the source at the press. `None` while no button is held.
    began_with: Option<Size>,
    /// Where the source last saw the pointer. `None` while it does not.
    at: Option<Point>,
}

impl Interaction {
    /// Whether the source is in the middle of a press.
    pub fn is_holding(&self) -> bool {
        !self.held.is_empty()
    }

    /// The buttons the source thinks are down.
    pub fn held(&self) -> &[PointerButton] {
        &self.held
    }

    /// The size of the source to make the next [`SourceMap`] and
    /// [`InputTarget`] with: that at the press, or else the `current` one.
    pub fn source_size(&self, current: Size) -> Size {
        self.began_with.unwrap_or(current)
    }

    /// Whether what the pointer does at `local` is for the source. When it
    /// is not, it is the overlay's own: moving it, resizing it.
    pub fn takes(&self, map: &SourceMap, local: Point) -> bool {
        self.is_holding() || map.source_point(local).is_some()
    }

    /// The pointer is at `local`.
    pub fn moved(&mut self, map: &SourceMap, local: Point) -> Option<SourceInput> {
        if !self.takes(map, local) {
            return self.left();
        }
        let at = map.nearest_source_point(local);
        if self.at == Some(at) {
            return None;
        }
        self.at = Some(at);
        Some(SourceInput {
            at,
            input: PointerInput::Move,
        })
    }

    /// A button went down at `local`. Empty when the press is the overlay's.
    pub fn pressed(
        &mut self,
        map: &SourceMap,
        local: Point,
        button: PointerButton,
        clicks: u8,
    ) -> Vec<SourceInput> {
        if !self.takes(map, local) {
            return Vec::new();
        }
        let mut inputs = Vec::with_capacity(2);
        // The release of an earlier press got lost on its way here.
        if self.held.contains(&button) {
            inputs.extend(self.released(map, local, button));
        }
        let at = map.nearest_source_point(local);
        self.began_with = Some(map.source);
        self.held.push(button);
        self.at = Some(at);
        inputs.push(SourceInput {
            at,
            input: PointerInput::Down {
                button,
                clicks: clicks.max(1),
            },
        });
        inputs
    }

    /// A button came up at `local`. `None` when the source was not told of
    /// its press.
    pub fn released(
        &mut self,
        map: &SourceMap,
        local: Point,
        button: PointerButton,
    ) -> Option<SourceInput> {
        let index = self.held.iter().position(|held| *held == button)?;
        let at = map.nearest_source_point(local);
        self.held.remove(index);
        if self.held.is_empty() {
            self.began_with = None;
        }
        self.at = Some(at);
        Some(SourceInput {
            at,
            input: PointerInput::Up { button },
        })
    }

    /// The wheel turned at `local`. `None` when nothing is to scroll there.
    pub fn scrolled(
        &mut self,
        map: &SourceMap,
        local: Point,
        x: i32,
        y: i32,
    ) -> Option<SourceInput> {
        if (x, y) == (0, 0) || !self.takes(map, local) {
            return None;
        }
        let at = map.nearest_source_point(local);
        self.at = Some(at);
        Some(SourceInput {
            at,
            input: PointerInput::Scroll { x, y },
        })
    }

    /// The pointer left the overlay or its picture. A press goes on.
    pub fn left(&mut self) -> Option<SourceInput> {
        if self.is_holding() {
            return None;
        }
        self.at.take().map(|at| SourceInput {
            at,
            input: PointerInput::Leave,
        })
    }

    /// The overlay stops forwarding, or the system took the pointer away:
    /// every held button comes up where the source last saw the pointer.
    pub fn interrupted(&mut self) -> Vec<SourceInput> {
        self.began_with = None;
        let Some(at) = self.at else {
            return Vec::new();
        };
        let mut inputs: Vec<SourceInput> = self
            .held
            .drain(..)
            .map(|button| SourceInput {
                at,
                input: PointerInput::Up { button },
            })
            .collect();
        inputs.extend(self.left());
        inputs
    }
}

/// The source an input goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputTarget {
    /// The overlay the user's pointer is on.
    pub overlay: OverlayId,
    pub source: CaptureTarget,
    /// The size of the source in the pixels that inputs are counted in. The
    /// system can place the source in other units or, for a moment, at
    /// another size; an injector scales with [`InputTarget::place`].
    pub source_size: Size,
    /// Shift, Control and the others as the user held them at the time, in
    /// the system's own bits. The source can be behind, and by the time it
    /// is given the input they may be up again.
    pub keys: u64,
    /// For a source that is a monitor: the window the input is for, where the
    /// system said so at the time. `None` leaves finding it to the injector.
    pub window: Option<u64>,
    /// How far apart two scrolls can be, in source pixels, and still be for
    /// the same thing. See [`SourceMap::drift`].
    pub drift: Size,
}

impl InputTarget {
    /// Where the middle of the source pixel `at` is while the source is at
    /// `origin` with `extent`, in whatever unit those two are in.
    pub fn place(&self, at: Point, origin: (f64, f64), extent: (f64, f64)) -> (f64, f64) {
        place_of_pixel(at, self.source_size, origin, extent)
    }
}

/// Where the middle of a pixel of a source of `size` pixels is while the
/// source is at `origin` with `extent`, in whatever unit those two are in.
/// During a drag these three stay those of the press, also when the source is
/// moved or resized by it: a pixel beyond the old size is beyond the old
/// extent.
pub fn place_of_pixel(at: Point, size: Size, origin: (f64, f64), extent: (f64, f64)) -> (f64, f64) {
    let axis = |at: i32, size: u32, origin: f64, extent: f64| {
        origin + (f64::from(at) + 0.5) * extent / f64::from(size.max(1))
    };
    (
        axis(at.x, size.width, origin.0, extent.0),
        axis(at.y, size.height, origin.1, extent.1),
    )
}

/// A system's way of giving input to a source. Called from the forwarder's
/// thread only.
pub trait InputInjector {
    /// Gives one input to the source. Input that belongs to a press the
    /// injector refused (its moves and its release) is dropped with `Ok`.
    fn inject(&mut self, target: &InputTarget, input: SourceInput) -> Result<(), InputRefusal>;
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Job {
    Input(InputTarget, SourceInput),
    /// What became of the overlay's earlier inputs no longer matters.
    Forget(OverlayId),
}

#[derive(Debug, Default)]
struct Queue {
    jobs: VecDeque<Job>,
    /// The thread is handing something over right now.
    busy: bool,
    closed: bool,
}

#[derive(Debug, Default)]
struct Shared {
    queue: Mutex<Queue>,
    changed: Condvar,
    /// Everything queued has been handed over.
    done: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

type MakeInjector = Box<dyn FnOnce() -> Box<dyn InputInjector> + Send>;

/// Hands input to an [`InputInjector`] on a thread of its own and reports
/// what became of it with [`BackendEvent::InputOutcome`].
///
/// The thread starts with the first input, so an app whose user never turns
/// interactive mode on has none, and it sleeps while there is nothing to
/// hand over.
pub struct Forwarder {
    shared: Arc<Shared>,
    events: EventSink,
    /// Taken by the thread when it starts.
    make: Option<MakeInjector>,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for Forwarder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Forwarder")
            .field("running", &self.thread.is_some())
            .finish_non_exhaustive()
    }
}

impl Forwarder {
    /// `make` builds the injector on the forwarder's thread.
    pub fn new(
        events: EventSink,
        make: impl FnOnce() -> Box<dyn InputInjector> + Send + 'static,
    ) -> Self {
        Self {
            shared: Arc::default(),
            events,
            make: Some(Box::new(make)),
            thread: None,
        }
    }

    /// Queues an input. Never blocks.
    pub fn send(&mut self, target: InputTarget, input: SourceInput) {
        self.start();
        let mut queue = self.shared.lock();
        // A source that is behind gets the newest move, and all the
        // scrolling at once, instead of every step of the way.
        if is_merged(&mut queue.jobs, &target, input) {
            return;
        }
        queue.jobs.push_back(Job::Input(target, input));
        drop(queue);
        self.shared.changed.notify_one();
    }

    /// The overlay stops forwarding: what its source has not been given yet
    /// is not given any more. A source that is behind must not go on being
    /// clicked after the user turned that off. Only the releases of presses
    /// it did get still come, so call this after they were sent.
    pub fn withdraw(&mut self, overlay: OverlayId) {
        if self.thread.is_some() {
            withdraw(&mut self.shared.lock().jobs, |other| other == overlay);
        }
    }

    /// Interactive mode of the overlay was turned off, or the overlay was
    /// closed. Like [`Self::withdraw`], and the outcome of its next input is
    /// reported whatever the last one was.
    pub fn forget(&mut self, overlay: OverlayId) {
        if self.thread.is_none() {
            return;
        }
        self.withdraw(overlay);
        self.shared.lock().jobs.push_back(Job::Forget(overlay));
        self.shared.changed.notify_one();
    }

    /// Waits until everything queued has been handed over, but no longer
    /// than `timeout`. For the end of the process, which does not wait for
    /// the thread and would leave a button down in a source that is behind.
    pub fn finish(&self, timeout: Duration) {
        if self.thread.is_some() {
            let _ = self
                .shared
                .done
                .wait_timeout_while(self.shared.lock(), timeout, |queue| {
                    queue.busy || !queue.jobs.is_empty()
                });
        }
    }

    fn start(&mut self) {
        let Some(make) = self.make.take() else {
            return;
        };
        let shared = Arc::clone(&self.shared);
        let events = self.events.clone();
        let started = std::thread::Builder::new()
            .name("ulo-input".into())
            .spawn(move || run(&shared, &events, make().as_mut()));
        match started {
            Ok(thread) => self.thread = Some(thread),
            Err(error) => tracing::error!(%error, "could not start the input thread"),
        }
    }
}

impl Drop for Forwarder {
    /// Hands over the releases that are queued, so no button stays down in
    /// a source, and ends the thread.
    fn drop(&mut self) {
        {
            let mut queue = self.shared.lock();
            withdraw(&mut queue.jobs, |_| true);
            queue.closed = true;
        }
        self.shared.changed.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Makes an input part of what is queued last, if that is possible.
fn is_merged(jobs: &mut VecDeque<Job>, target: &InputTarget, input: SourceInput) -> bool {
    let mut latest = jobs.iter_mut().rev();
    let Some(Job::Input(last_target, last)) = latest.next() else {
        return false;
    };
    match (&mut last.input, input.input) {
        (PointerInput::Move, PointerInput::Move) if last_target == target => {
            *last = input;
            true
        }
        (PointerInput::Scroll { .. }, PointerInput::Scroll { .. }) if last_target == target => {
            is_added(last, target, input)
        }
        // The hand moves a little between two steps of the wheel. Only
        // scrolls name a window, so the target of the move can differ.
        (PointerInput::Move, PointerInput::Scroll { .. })
            if last_target.overlay == target.overlay =>
        {
            let Some(Job::Input(scroll_target, scroll)) = latest.next() else {
                return false;
            };
            let added = scroll_target == target && is_added(scroll, target, input);
            if added {
                last.at = input.at;
            }
            added
        }
        _ => false,
    }
}

/// Adds a scroll to an earlier one near it, which stays where it began.
fn is_added(earlier: &mut SourceInput, target: &InputTarget, newer: SourceInput) -> bool {
    let (from, to, drift) = (earlier.at, newer.at, target.drift);
    if from.x.abs_diff(to.x) > drift.width || from.y.abs_diff(to.y) > drift.height {
        return false;
    }
    let (PointerInput::Scroll { x, y }, PointerInput::Scroll { x: dx, y: dy }) =
        (&mut earlier.input, newer.input)
    else {
        return false;
    };
    *x = x.saturating_add(dx);
    *y = y.saturating_add(dy);
    true
}

/// Takes out what the sources of some overlays have not been given yet,
/// except the releases of presses they did get.
fn withdraw(jobs: &mut VecDeque<Job>, of: impl Fn(OverlayId) -> bool) {
    // The presses taken out whose releases have not been met yet.
    let mut taken: Vec<(OverlayId, PointerButton)> = Vec::new();
    jobs.retain(|job| {
        let Job::Input(target, input) = job else {
            return true;
        };
        if !of(target.overlay) {
            return true;
        }
        match input.input {
            PointerInput::Down { button, .. } => {
                taken.push((target.overlay, button));
                false
            }
            PointerInput::Up { button } => {
                let press = taken
                    .iter()
                    .position(|press| *press == (target.overlay, button));
                press.map(|press| taken.swap_remove(press)).is_none()
            }
            PointerInput::Leave => true,
            PointerInput::Move | PointerInput::Scroll { .. } => false,
        }
    });
}

fn run(shared: &Shared, events: &EventSink, injector: &mut dyn InputInjector) {
    let mut outcomes: BTreeMap<OverlayId, Option<InputRefusal>> = BTreeMap::new();
    let mut last_move: Option<Instant> = None;
    while let Some(job) = next_job(shared, last_move) {
        let (target, input) = match job {
            Job::Forget(overlay) => {
                outcomes.remove(&overlay);
                continue;
            }
            Job::Input(target, input) => (target, input),
        };
        // One input that goes wrong must not end the thread: every later one
        // would wait in the queue for ever.
        let injected = catch_unwind(AssertUnwindSafe(|| injector.inject(&target, input)));
        let refused = injected
            .unwrap_or_else(|_| {
                tracing::error!("an input could not be handed over");
                Err(InputRefusal::Failed)
            })
            .err();
        match input.input {
            PointerInput::Move => last_move = Some(Instant::now()),
            // Only what the user did on purpose is worth a message. A
            // pointer that wanders over a title bar is not.
            PointerInput::Down { .. } | PointerInput::Scroll { .. } => {
                if outcomes.insert(target.overlay, refused) != Some(refused) {
                    events.send(BackendEvent::InputOutcome {
                        overlay: target.overlay,
                        refused,
                    });
                }
            }
            PointerInput::Up { .. } | PointerInput::Leave => {}
        }
    }
}

/// Waits for the next job. A move that nothing follows waits until
/// [`MOVE_SPACING`] after the last one, in case a newer one replaces it.
/// `None` when the forwarder is gone and everything is handed over.
fn next_job(shared: &Shared, last_move: Option<Instant>) -> Option<Job> {
    let mut queue = shared.lock();
    queue.busy = false;
    if queue.jobs.is_empty() {
        shared.done.notify_all();
    }
    loop {
        let lone_move = queue.jobs.len() == 1
            && matches!(
                queue.jobs.front(),
                Some(Job::Input(_, input)) if input.input == PointerInput::Move
            );
        let early = last_move
            .filter(|_| lone_move && !queue.closed)
            .and_then(|last| MOVE_SPACING.checked_sub(last.elapsed()))
            .filter(|wait| !wait.is_zero());
        if let Some(wait) = early {
            queue = shared
                .changed
                .wait_timeout(queue, wait)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
            continue;
        }
        if let Some(job) = queue.jobs.pop_front() {
            queue.busy = true;
            return Some(job);
        }
        if queue.closed {
            return None;
        }
        queue = shared
            .changed
            .wait(queue)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{self, Receiver, Sender};

    use proptest::prelude::*;

    use super::*;
    use crate::view::ContentFit;

    const SOURCE: Size = Size::new(1920, 1080);

    fn at(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    fn view(fit: ContentFit, zoom_percent: u16, pan_x: i16, pan_y: i16) -> ViewSpec {
        ViewSpec {
            fit,
            zoom_percent,
            pan_x,
            pan_y,
        }
    }

    fn bare(crop: Option<Rect>, surface: Size, view: &ViewSpec) -> SourceMap {
        SourceMap::new(SOURCE, crop, surface, view, &OverlayStyle::default(), 100).expect("map")
    }

    #[test]
    fn at_full_size_every_pixel_is_its_own() {
        let map = bare(None, SOURCE, &ViewSpec::default());
        for point in [at(0, 0), at(1919, 1079), at(700, 3)] {
            assert_eq!(map.source_point(point), Some(point));
        }
        assert_eq!(map.source_point(at(1920, 0)), None);
        assert_eq!(map.source_point(at(0, -1)), None);
    }

    #[test]
    fn a_smaller_overlay_hits_the_middle_of_what_a_pixel_shows() {
        let map = bare(None, Size::new(480, 270), &ViewSpec::default());
        assert_eq!(map.source_point(at(0, 0)), Some(at(2, 2)));
        assert_eq!(map.source_point(at(240, 135)), Some(at(962, 542)));
        assert_eq!(map.source_point(at(479, 269)), Some(at(1918, 1078)));
    }

    #[test]
    fn crop_and_zoom_shift_the_point() {
        let crop = Rect::new(1000, 500, 400, 200);
        let map = bare(Some(crop), Size::new(400, 200), &ViewSpec::default());
        assert_eq!(map.source_point(at(10, 20)), Some(at(1010, 520)));
        // Twice as large, looking at the crop's bottom right quarter.
        let zoomed = view(ContentFit::Contain, 200, 1000, 1000);
        let map = bare(Some(crop), Size::new(400, 200), &zoomed);
        assert_eq!(map.source_point(at(0, 0)), Some(at(1200, 600)));
        assert_eq!(map.source_point(at(399, 199)), Some(at(1399, 699)));
    }

    #[test]
    fn beside_the_picture_there_is_nothing_to_hit() {
        // 1920x1080 in a square: bars above and below.
        let map = bare(None, Size::new(400, 400), &ViewSpec::default());
        assert_eq!(map.source_point(at(200, 86)), None);
        assert!(map.source_point(at(200, 87)).is_some());
        assert!(map.source_point(at(200, 311)).is_some());
        assert_eq!(map.source_point(at(200, 312)), None);
        assert_eq!(map.nearest_source_point(at(200, -900)).y, 2);
    }

    #[test]
    fn border_and_round_corners_are_the_overlays_own() {
        let style = OverlayStyle {
            corner_radius: 20,
            border_width: 3,
            ..OverlayStyle::default()
        };
        let surface = Size::new(480, 270);
        let map =
            SourceMap::new(SOURCE, None, surface, &ViewSpec::default(), &style, 200).expect("map");
        // Twice the logical width at 200 percent.
        assert_eq!(map.source_point(at(5, 135)), None);
        assert!(map.source_point(at(6, 135)).is_some());
        assert_eq!(map.source_point(at(8, 8)), None);
        assert_eq!(map.source_point(at(471, 261)), None);
        assert!(map.source_point(at(20, 20)).is_some());
    }

    #[test]
    fn without_a_picture_there_is_no_map() {
        let map = |source, crop, surface| {
            SourceMap::new(
                source,
                crop,
                surface,
                &ViewSpec::default(),
                &OverlayStyle::default(),
                100,
            )
        };
        assert!(map(Size::new(0, 0), None, SOURCE).is_none());
        assert!(map(SOURCE, None, Size::new(0, 9)).is_none());
        assert!(map(SOURCE, Some(Rect::new(5000, 0, 10, 10)), SOURCE).is_none());
    }

    fn any_view() -> impl Strategy<Value = ViewSpec> {
        (
            prop_oneof![
                Just(ContentFit::Contain),
                Just(ContentFit::Cover),
                Just(ContentFit::Stretch)
            ],
            100u16..=1600,
            -1000i16..=1000,
            -1000i16..=1000,
        )
            .prop_map(|(fit, zoom, pan_x, pan_y)| view(fit, zoom, pan_x, pan_y))
    }

    fn any_size() -> impl Strategy<Value = Size> {
        (1u32..5000, 1u32..5000).prop_map(|(width, height)| Size::new(width, height))
    }

    fn any_crop() -> impl Strategy<Value = Option<Rect>> {
        proptest::option::of(
            (-50i32..5000, -50i32..5000, 1u32..5000, 1u32..5000)
                .prop_map(|(x, y, width, height)| Rect::new(x, y, width, height)),
        )
    }

    proptest! {
        /// Whatever the crop, fit, zoom and pan: a hit is inside the source
        /// and inside the crop, so what a crop hides cannot be clicked.
        #[test]
        fn a_hit_is_inside_what_is_shown(
            source in any_size(),
            crop in any_crop(),
            surface in any_size(),
            view in any_view(),
            x in -100i32..5100,
            y in -100i32..5100,
        ) {
            let style = OverlayStyle::default();
            let Some(map) = SourceMap::new(source, crop, surface, &view, &style, 100) else {
                return Ok(());
            };
            let whole = Rect::new(0, 0, source.width, source.height);
            let shown = crop.map_or(Some(whole), |crop| crop.clamped_to(whole));
            let nearest = map.nearest_source_point(at(x, y));
            prop_assert!(shown.is_some_and(|shown| shown.contains(nearest)));
            if let Some(hit) = map.source_point(at(x, y)) {
                prop_assert_eq!(hit, nearest);
                prop_assert!(x >= 0 && y >= 0);
                prop_assert!((x as u32) < surface.width && (y as u32) < surface.height);
            }
        }

        /// Drawing the hit pixel puts it back under the pointer: the map is
        /// the inverse of what the shader does with the same numbers.
        #[test]
        fn a_hit_is_what_is_drawn_there(
            source in any_size(),
            crop in any_crop(),
            surface in any_size(),
            view in any_view(),
            across in 0.0f64..1.0,
            down in 0.0f64..1.0,
        ) {
            let local = at(
                (across * f64::from(surface.width)) as i32,
                (down * f64::from(surface.height)) as i32,
            );
            let style = OverlayStyle::default();
            let Some(map) = SourceMap::new(source, crop, surface, &view, &style, 100) else {
                return Ok(());
            };
            let Some(hit) = map.source_point(local) else {
                return Ok(());
            };
            let whole = Rect::new(0, 0, source.width, source.height);
            let shown = crop.and_then(|crop| crop.clamped_to(whole)).unwrap_or(whole);
            let drawn = crate::look::draw_constants(source, shown, surface, &view, &style, 100)
                .expect("a map means a picture")
                .map(f64::from);
            // The shader's way: from the pixel's middle to a texture coordinate.
            let texel = |local: i32, dest: f64, extent: f64, start: f64, part: f64, size: u32| {
                (start + (f64::from(local) + 0.5 - dest) / extent * part) * f64::from(size)
            };
            let u = texel(local.x, drawn[4], drawn[6], drawn[0], drawn[2], source.width);
            let v = texel(local.y, drawn[5], drawn[7], drawn[1], drawn[3], source.height);
            prop_assert!((u - f64::from(hit.x)) > -0.01 && (u - f64::from(hit.x)) < 1.01);
            prop_assert!((v - f64::from(hit.y)) > -0.01 && (v - f64::from(hit.y)) < 1.01);
        }

        /// Moving right or down on the overlay never moves back in the source.
        #[test]
        fn the_map_keeps_the_order(
            source in any_size(),
            surface in any_size(),
            view in any_view(),
            a in 0i32..5000,
            b in 0i32..5000,
        ) {
            let style = OverlayStyle::default();
            let Some(map) = SourceMap::new(source, None, surface, &view, &style, 100) else {
                return Ok(());
            };
            let (low, high) = (a.min(b), a.max(b));
            let first = map.nearest_source_point(at(low, low));
            let second = map.nearest_source_point(at(high, high));
            prop_assert!(first.x <= second.x && first.y <= second.y);
        }
    }

    #[derive(Debug, Clone, Copy)]
    enum Act {
        Move(i32, i32),
        Down(i32, i32, PointerButton),
        Up(i32, i32, PointerButton),
        Scroll(i32, i32),
        Leave,
        Interrupt,
    }

    fn any_act() -> impl Strategy<Value = Act> {
        let button = prop_oneof![
            Just(PointerButton::Left),
            Just(PointerButton::Right),
            Just(PointerButton::Middle)
        ];
        // The overlay is 400x400 with bars above 87 and below 312.
        let spot = (-50i32..450, -50i32..450);
        prop_oneof![
            spot.clone().prop_map(|(x, y)| Act::Move(x, y)),
            (spot.clone(), button.clone()).prop_map(|((x, y), b)| Act::Down(x, y, b)),
            (spot.clone(), button).prop_map(|((x, y), b)| Act::Up(x, y, b)),
            spot.prop_map(|(x, y)| Act::Scroll(x, y)),
            Just(Act::Leave),
            Just(Act::Interrupt),
        ]
    }

    proptest! {
        /// The promises of `Interaction`, for any sequence of events.
        #[test]
        fn no_button_ever_stays_down_in_the_source(
            acts in proptest::collection::vec(any_act(), 0..60),
        ) {
            let map = bare(None, Size::new(400, 400), &ViewSpec::default());
            let mut interaction = Interaction::default();
            let mut down: Vec<PointerButton> = Vec::new();
            let mut present = false;
            for act in acts.into_iter().chain([Act::Interrupt]) {
                let inputs: Vec<SourceInput> = match act {
                    Act::Move(x, y) => interaction.moved(&map, at(x, y)).into_iter().collect(),
                    Act::Down(x, y, button) => interaction.pressed(&map, at(x, y), button, 1),
                    Act::Up(x, y, button) => {
                        interaction.released(&map, at(x, y), button).into_iter().collect()
                    }
                    Act::Scroll(x, y) => {
                        interaction.scrolled(&map, at(x, y), 0, 120).into_iter().collect()
                    }
                    Act::Leave => interaction.left().into_iter().collect(),
                    Act::Interrupt => interaction.interrupted(),
                };
                for input in inputs {
                    prop_assert!(Rect::new(0, 0, 1920, 1080).contains(input.at));
                    match input.input {
                        PointerInput::Down { button, .. } => {
                            prop_assert!(!down.contains(&button));
                            down.push(button);
                            present = true;
                        }
                        PointerInput::Up { button } => {
                            prop_assert!(down.contains(&button));
                            down.retain(|held| *held != button);
                        }
                        PointerInput::Leave => {
                            prop_assert!(present && down.is_empty());
                            present = false;
                        }
                        PointerInput::Move | PointerInput::Scroll { .. } => present = true,
                    }
                }
                prop_assert_eq!(interaction.is_holding(), !down.is_empty());
                if matches!(act, Act::Interrupt) {
                    prop_assert!(down.is_empty() && !present);
                }
            }
        }
    }

    #[test]
    fn one_place_is_as_wide_as_the_hand_strays_on_the_overlay() {
        let drift = |source: Size, crop: Option<Rect>| {
            let view = ViewSpec::default();
            let surface = Size::new(320, 180);
            SourceMap::new(source, crop, surface, &view, &OverlayStyle::default(), 100)
                .expect("a map")
                .drift()
        };
        let source = Size::new(3840, 2160);
        assert_eq!(drift(source, None), Size::new(144, 144));
        let crop = Rect::new(500, 500, 320, 180);
        assert_eq!(drift(source, Some(crop)), Size::new(12, 12));
    }

    #[test]
    fn a_drag_that_resizes_its_source_goes_on_in_the_size_it_began_with() {
        let map = |width: u32| {
            SourceMap::new(
                Size::new(width, 600),
                None,
                Size::new(400, 300),
                &ViewSpec {
                    fit: ContentFit::Stretch,
                    ..ViewSpec::default()
                },
                &OverlayStyle::default(),
                100,
            )
            .expect("a map")
        };
        let mut interaction = Interaction::default();
        let left = PointerButton::Left;
        // As a backend does it, with the size the source has by then.
        let now = |interaction: &Interaction, width: u32| {
            map(interaction.source_size(Size::new(width, 600)).width)
        };
        interaction.pressed(&map(800), at(396, 100), left, 1);
        let moved = interaction.moved(&now(&interaction, 800), at(392, 100));
        let moved = moved.expect("a move").at;
        // The source has followed. The pointer rests, so nothing changes.
        let map_now = now(&interaction, 792);
        assert_eq!(interaction.moved(&map_now, at(392, 100)), None);
        let up = interaction.released(&map_now, at(392, 100), left);
        assert_eq!(up.expect("a release").at, moved);
        // Without a button the size it has now counts.
        let hover = interaction.moved(&now(&interaction, 400), at(392, 100));
        let hover = hover.expect("a move");
        assert_eq!(hover.at.x, 392);
        interaction.left();
        assert_eq!(interaction, Interaction::default());
    }

    #[test]
    fn a_press_stays_the_sources_until_its_release() {
        let map = bare(None, Size::new(400, 400), &ViewSpec::default());
        let mut interaction = Interaction::default();
        let left = PointerButton::Left;
        // On a bar beside the picture: the overlay's own.
        assert!(interaction.pressed(&map, at(200, 10), left, 1).is_empty());
        assert_eq!(interaction.released(&map, at(200, 10), left), None);
        assert_eq!(interaction.pressed(&map, at(200, 200), left, 1).len(), 1);
        // Far outside: the source sees the pointer at its edge.
        let dragged = interaction.moved(&map, at(9000, 200)).expect("a move");
        assert_eq!(dragged.at.x, 1917);
        assert_eq!(interaction.left(), None);
        let released = interaction
            .released(&map, at(9000, 9000), left)
            .expect("a release");
        assert_eq!(released.input, PointerInput::Up { button: left });
        assert_eq!(
            interaction.left().map(|input| input.input),
            Some(PointerInput::Leave)
        );
        assert_eq!(interaction.left(), None);
    }

    #[test]
    fn a_pixel_of_the_source_is_placed_by_its_middle_and_scaled() {
        let target = InputTarget {
            overlay: OverlayId(1),
            source: CaptureTarget::window(7),
            source_size: Size::new(200, 100),
            keys: 0,
            window: None,
            drift: Size::new(24, 24),
        };
        assert_eq!(
            target.place(at(10, 20), (50.0, 60.0), (200.0, 100.0)),
            (60.5, 80.5)
        );
        // The same window in points on a display of twice the density.
        assert_eq!(
            target.place(at(10, 20), (50.0, 60.0), (100.0, 50.0)),
            (55.25, 70.25)
        );
    }

    /// An injector that tells the test what it got and answers as told.
    struct Recording {
        got: Sender<SourceInput>,
        gate: Option<Receiver<()>>,
        refuse: Arc<Mutex<Option<InputRefusal>>>,
    }

    impl InputInjector for Recording {
        fn inject(&mut self, _: &InputTarget, input: SourceInput) -> Result<(), InputRefusal> {
            if let Some(gate) = &self.gate {
                let _ = gate.recv();
            }
            let _ = self.got.send(input);
            assert!(input.at.x != BROKEN, "an input that goes wrong");
            match *self.refuse.lock().expect("lock") {
                Some(refusal) => Err(refusal),
                None => Ok(()),
            }
        }
    }

    struct Bench {
        forwarder: Forwarder,
        got: Receiver<SourceInput>,
        outcomes: Receiver<BackendEvent>,
        refuse: Arc<Mutex<Option<InputRefusal>>>,
    }

    /// An input at this place makes the injector panic.
    const BROKEN: i32 = -77;

    fn bench(gate: Option<Receiver<()>>) -> Bench {
        let (got_sender, got) = mpsc::channel();
        let (event_sender, outcomes) = mpsc::channel();
        let refuse = Arc::new(Mutex::new(None));
        let answer = Arc::clone(&refuse);
        let events = EventSink::new(move |event| {
            let _ = event_sender.send(event);
        });
        let forwarder = Forwarder::new(events, move || {
            Box::new(Recording {
                got: got_sender,
                gate,
                refuse: answer,
            })
        });
        Bench {
            forwarder,
            got,
            outcomes,
            refuse,
        }
    }

    const TARGET: InputTarget = InputTarget {
        overlay: OverlayId(3),
        source: CaptureTarget::window(7),
        source_size: SOURCE,
        keys: 0,
        window: None,
        drift: Size::new(24, 24),
    };
    const LEFT: PointerButton = PointerButton::Left;
    const WAIT: Duration = Duration::from_secs(10);

    fn input(x: i32, input: PointerInput) -> SourceInput {
        SourceInput {
            at: at(x, 0),
            input,
        }
    }

    const DOWN: PointerInput = PointerInput::Down {
        button: LEFT,
        clicks: 1,
    };

    #[test]
    fn an_input_that_goes_wrong_does_not_stop_the_ones_after_it() {
        let mut bench = bench(None);
        for x in [BROKEN, 5] {
            bench.forwarder.send(TARGET, input(x, DOWN));
            assert_eq!(bench.got.recv_timeout(WAIT), Ok(input(x, DOWN)));
        }
    }

    #[test]
    fn a_slow_source_gets_the_newest_move_and_every_click() {
        let (open, gate) = mpsc::channel();
        let mut bench = bench(Some(gate));
        // The first input keeps the injector busy while the rest queues up.
        bench.forwarder.send(TARGET, input(0, DOWN));
        std::thread::sleep(Duration::from_millis(50));
        for x in 1..=20 {
            bench.forwarder.send(TARGET, input(x, PointerInput::Move));
        }
        bench
            .forwarder
            .send(TARGET, input(20, PointerInput::Up { button: LEFT }));
        for _ in 0..3 {
            bench
                .forwarder
                .send(TARGET, input(21, PointerInput::Scroll { x: 1, y: -120 }));
        }
        drop(open);
        let got: Vec<SourceInput> = (0..4)
            .map(|_| bench.got.recv_timeout(WAIT).expect("an input"))
            .collect();
        assert_eq!(
            got,
            [
                input(0, DOWN),
                input(20, PointerInput::Move),
                input(20, PointerInput::Up { button: LEFT }),
                input(21, PointerInput::Scroll { x: 3, y: -360 }),
            ]
        );
    }

    #[test]
    fn what_a_slow_source_was_not_given_yet_is_withdrawn() {
        const UP: PointerInput = PointerInput::Up { button: LEFT };
        const OTHER: InputTarget = InputTarget {
            overlay: OverlayId(4),
            ..TARGET
        };
        // By turning it off, and by quitting the app.
        for quit in [false, true] {
            let (open, gate) = mpsc::channel();
            let mut bench = bench(Some(gate));
            bench.forwarder.send(TARGET, input(0, DOWN));
            std::thread::sleep(Duration::from_millis(50));
            for (x, step) in [
                (1, PointerInput::Move),
                (2, UP),
                // Impatient clicks and scrolling, and one more press that
                // is still held when it all ends.
                (3, DOWN),
                (3, UP),
                (4, PointerInput::Scroll { x: 0, y: 120 }),
                (5, DOWN),
                (6, PointerInput::Move),
                (6, UP),
                (6, PointerInput::Leave),
            ] {
                bench.forwarder.send(TARGET, input(x, step));
            }
            let mut expected = vec![input(0, DOWN), input(2, UP), input(6, PointerInput::Leave)];
            if !quit {
                // Another overlay's clicks are not touched.
                bench.forwarder.send(OTHER, input(7, DOWN));
                bench.forwarder.withdraw(TARGET.overlay);
                expected.push(input(7, DOWN));
            }
            let forwarder = bench.forwarder;
            let quitting = std::thread::spawn(move || {
                if quit {
                    drop(forwarder);
                    None
                } else {
                    Some(forwarder)
                }
            });
            std::thread::sleep(Duration::from_millis(50));
            drop(open);
            let got: Vec<SourceInput> = expected
                .iter()
                .map(|_| bench.got.recv_timeout(WAIT).expect("an input"))
                .collect();
            assert_eq!(got, expected);
            drop(quitting.join().expect("the forwarder ends"));
            assert!(bench.got.recv().is_err(), "nothing else comes");
        }
    }

    #[test]
    fn an_outcome_is_reported_when_it_changes_and_only_for_deeds() {
        let mut bench = bench(None);
        let outcome = |refused| BackendEvent::InputOutcome {
            overlay: TARGET.overlay,
            refused,
        };
        let click = |bench: &mut Bench| {
            bench.forwarder.send(TARGET, input(5, DOWN));
            bench.got.recv_timeout(WAIT).expect("the press");
        };
        click(&mut bench);
        assert_eq!(bench.outcomes.recv_timeout(WAIT), Ok(outcome(None)));

        *bench.refuse.lock().expect("lock") = Some(InputRefusal::Elevated);
        bench.forwarder.send(TARGET, input(6, PointerInput::Move));
        bench.got.recv_timeout(WAIT).expect("the move");
        click(&mut bench);
        click(&mut bench);
        assert_eq!(
            bench.outcomes.recv_timeout(WAIT),
            Ok(outcome(Some(InputRefusal::Elevated)))
        );
        // Turned off and on again: the same answer is news once more.
        bench.forwarder.forget(TARGET.overlay);
        click(&mut bench);
        assert_eq!(
            bench.outcomes.recv_timeout(WAIT),
            Ok(outcome(Some(InputRefusal::Elevated)))
        );
        drop(bench.forwarder);
        assert!(bench.outcomes.try_recv().is_err());
    }

    #[test]
    fn small_moves_between_scrolls_do_not_pile_up() {
        let (open, gate) = mpsc::channel();
        let mut bench = bench(Some(gate));
        bench.forwarder.send(TARGET, input(0, DOWN));
        bench
            .forwarder
            .send(TARGET, input(0, PointerInput::Up { button: LEFT }));
        std::thread::sleep(Duration::from_millis(50));
        let scrolled = InputTarget {
            window: Some(9),
            ..TARGET
        };
        for x in 1..=20 {
            bench
                .forwarder
                .send(scrolled, input(x, PointerInput::Scroll { x: 0, y: 120 }));
            bench
                .forwarder
                .send(TARGET, input(x + 1, PointerInput::Move));
        }
        // Another place and another window get their own.
        bench
            .forwarder
            .send(scrolled, input(300, PointerInput::Scroll { x: 0, y: 120 }));
        bench
            .forwarder
            .send(TARGET, input(301, PointerInput::Scroll { x: 0, y: 120 }));
        drop(open);
        bench.forwarder.finish(WAIT);
        let got: Vec<SourceInput> = bench.got.try_iter().skip(2).collect();
        assert_eq!(
            got,
            [
                input(1, PointerInput::Scroll { x: 0, y: 2400 }),
                input(21, PointerInput::Move),
                input(300, PointerInput::Scroll { x: 0, y: 120 }),
                input(301, PointerInput::Scroll { x: 0, y: 120 }),
            ]
        );
    }

    #[test]
    fn finishing_waits_for_a_slow_source_but_not_forever() {
        const UP: PointerInput = PointerInput::Up { button: LEFT };
        let (open, gate) = mpsc::channel();
        let mut bench = bench(Some(gate));
        bench.forwarder.send(TARGET, input(0, DOWN));
        bench.forwarder.send(TARGET, input(0, UP));
        let begun = Instant::now();
        bench.forwarder.finish(Duration::from_millis(50));
        assert!(begun.elapsed() >= Duration::from_millis(50));
        assert!(bench.got.try_recv().is_err(), "the source still thinks");

        drop(open);
        bench.forwarder.finish(WAIT);
        assert_eq!(bench.got.try_iter().count(), 2);
        let begun = Instant::now();
        bench.forwarder.finish(WAIT);
        assert!(begun.elapsed() < WAIT, "there is nothing to wait for");
    }

    #[test]
    fn a_forwarder_that_is_never_used_has_no_thread() {
        let mut bench = bench(None);
        bench.forwarder.finish(WAIT);
        bench.forwarder.forget(TARGET.overlay);
        assert!(bench.forwarder.thread.is_none());
        drop(bench.forwarder);
        assert!(bench.got.recv().is_err());
    }
}
