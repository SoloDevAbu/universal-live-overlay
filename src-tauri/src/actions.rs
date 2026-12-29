//! What a shortcut or a tray item does, run on one worker thread.
//!
//! Shortcut and tray handlers are called on the main thread, and the capture
//! engine must never be called from there: a backend may be waiting for the
//! main thread at that moment. So a handler only puts a [`Job`] into the
//! queue and returns. The thread sleeps while the queue is empty.
//!
//! Nothing here needs the webview: emergency recovery works while the main
//! window is closed, busy or gone.

use std::panic::AssertUnwindSafe;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use ulo_core::engine::{OverlayId, OverlayInfo, OverlayPatch, SessionEndReason};
use ulo_core::ipc::CAPTURE_SCREEN_PATH;
use ulo_core::shortcuts::{Accelerator, ShortcutAction};
use ulo_core::{Point, Rect};

use crate::overlays::OverlayService;
use crate::shortcuts::ShortcutService;

/// The parts of the desktop shell the actions use. The app implements it on
/// its window and event loop; tests record the calls.
pub trait Shell: Send {
    /// Brings the main window to the front, on the screen at `path` if given.
    fn show_main_window(&self, path: Option<&str>);
    /// Passes a pressed combination to the shortcut editor, in its
    /// canonical spelling.
    fn key_recorded(&self, accelerator: &str);
    /// Ends the process. Every overlay is already closed.
    fn exit(&self);
    /// Ends the process and starts the app again. Every overlay is already
    /// closed.
    fn restart(&self);
    /// Keeps AI agents from changing anything until the user lets them go
    /// on, from this moment.
    fn stop_agents(&self);
}

/// Where the mouse pointer was when a shortcut was pressed, as the answer
/// to the one question the actions ask: is it over this overlay frame?
///
/// It is not a position in desktop pixels, because on a Mac with displays
/// of different scaling one pixel position can be two places: the pixel
/// rectangles of two displays may overlap. Each system answers in a space
/// where that cannot happen.
#[derive(Clone)]
pub struct Pointer(Arc<dyn Fn(Rect) -> bool + Send + Sync>);

impl Pointer {
    /// A pointer that is over the frames `is_over` says it is over. The
    /// frames are in desktop pixels.
    pub fn new(is_over: impl Fn(Rect) -> bool + Send + Sync + 'static) -> Self {
        Self(Arc::new(is_over))
    }

    /// A pointer at a position in desktop pixels, for systems where a
    /// position in desktop pixels is one place.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub fn at_pixel(point: Point) -> Self {
        Self::new(move |frame| {
            let (x, y) = (i64::from(point.x), i64::from(point.y));
            let (left, top) = (i64::from(frame.x), i64::from(frame.y));
            x >= left
                && y >= top
                && x < left + i64::from(frame.width)
                && y < top + i64::from(frame.height)
        })
    }

    fn is_over(&self, frame: Rect) -> bool {
        (self.0)(frame)
    }
}

impl std::fmt::Debug for Pointer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pointer")
    }
}

/// One piece of work for the actions thread.
#[derive(Debug, Clone)]
pub enum Job {
    /// A registered key combination was pressed, with the pointer at
    /// `pointer`.
    Pressed {
        accelerator: Accelerator,
        pointer: Option<Pointer>,
    },
    /// Runs an action directly, as the tray menu does.
    Run {
        action: ShortcutAction,
        pointer: Option<Pointer>,
    },
    ShowMainWindow,
    /// An overlay was created, changed or closed. Carries no list: the
    /// thread asks for the overlays when it gets here, so a list that waited
    /// in the queue can never undo something newer.
    OverlaysChanged,
    /// The shortcut editor starts or stops waiting for keys. While it
    /// waits, a pressed combination goes to the editor and does not run.
    Recording(bool),
    /// These overlays were hidden together in another way than by a shortcut.
    /// The one that shows all brings back these, and none the user hid.
    Hidden(Vec<OverlayId>),
    /// Closes every overlay, then ends the process.
    Quit,
    /// Closes every overlay, then starts the app anew.
    Restart,
}

/// How long the shortcut editor may hold key presses back without asking
/// again. Emergency recovery is among them, so a window that hangs with the
/// editor open must not keep them for good.
const RECORDING_LIMIT: Duration = Duration::from_secs(60);

/// The queue's sending end, kept as app state.
#[derive(Debug)]
pub struct ActionQueue {
    sender: Mutex<Sender<Job>>,
}

impl ActionQueue {
    /// Starts the actions thread. It ends after [`Job::Quit`] or
    /// [`Job::Restart`], or when the queue is dropped.
    pub fn start(
        host: Arc<dyn OverlayService>,
        shortcuts: Arc<ShortcutService>,
        shell: Box<dyn Shell>,
    ) -> std::io::Result<Self> {
        Self::start_with(host, shortcuts, shell, RECORDING_LIMIT)
    }

    fn start_with(
        host: Arc<dyn OverlayService>,
        shortcuts: Arc<ShortcutService>,
        shell: Box<dyn Shell>,
        recording_limit: Duration,
    ) -> std::io::Result<Self> {
        let (sender, receiver) = mpsc::channel();
        let mut actions = Actions {
            host,
            shortcuts,
            shell,
            hidden_together: Vec::new(),
            recording_limit,
            recording_until: None,
        };
        std::thread::Builder::new()
            .name("ulo-actions".into())
            .spawn(move || actions.run(&receiver))?;
        Ok(Self {
            sender: Mutex::new(sender),
        })
    }

    /// Never blocks, so it is safe on the main thread.
    pub fn send(&self, job: Job) {
        let sender = self.sender.lock().unwrap_or_else(PoisonError::into_inner);
        // The thread is only gone after a quit.
        let _ = sender.send(job);
    }
}

enum Next {
    Continue,
    Stop,
}

struct Actions {
    host: Arc<dyn OverlayService>,
    shortcuts: Arc<ShortcutService>,
    shell: Box<dyn Shell>,
    /// The overlays the last "hide all" or emergency recovery took off the
    /// screen, so "show all" brings back those and not ones the user had
    /// hidden one by one before.
    hidden_together: Vec<OverlayId>,
    recording_limit: Duration,
    /// Set while the shortcut editor waits for keys.
    recording_until: Option<Instant>,
}

impl Actions {
    fn run(&mut self, jobs: &Receiver<Job>) {
        while let Ok(job) = jobs.recv() {
            // One job that goes wrong must not take the emergency shortcut
            // and the tray down with it for the rest of the session.
            let handled = std::panic::catch_unwind(AssertUnwindSafe(|| self.handle(job)));
            match handled {
                Ok(Next::Continue) => {}
                Ok(Next::Stop) => return,
                Err(_) => tracing::error!("a shortcut or tray action failed unexpectedly"),
            }
        }
    }

    fn handle(&mut self, job: Job) -> Next {
        match job {
            Job::Pressed {
                accelerator,
                pointer,
            } => {
                if self
                    .recording_until
                    .is_some_and(|until| Instant::now() < until)
                {
                    self.shell.key_recorded(&accelerator.to_string());
                }
                // Looked up here and not in the handler: the answer may
                // have changed while the press waited in the queue.
                else if let Some(action) = self.shortcuts.action_for(accelerator) {
                    self.perform(action, pointer);
                }
            }
            Job::Run { action, pointer } => self.perform(action, pointer),
            Job::ShowMainWindow => self.shell.show_main_window(None),
            Job::OverlaysChanged => {
                let overlays = self.host.overlays();
                let existing: Vec<OverlayId> = overlays.iter().map(|overlay| overlay.id).collect();
                // An overlay shown again by hand no longer waits to come
                // back with the others.
                self.hidden_together.retain(|id| {
                    overlays
                        .iter()
                        .any(|overlay| overlay.id == *id && !overlay.config.visible)
                });
                self.shortcuts.retain_overlays(&existing);
            }
            Job::Recording(active) => {
                self.recording_until = active.then(|| Instant::now() + self.recording_limit);
            }
            Job::Hidden(overlays) => self.remember_hidden(overlays),
            Job::Quit => {
                self.host.shutdown();
                self.shell.exit();
                return Next::Stop;
            }
            Job::Restart => {
                self.host.shutdown();
                self.shell.restart();
                return Next::Stop;
            }
        }
        Next::Continue
    }

    fn perform(&mut self, action: ShortcutAction, pointer: Option<Pointer>) {
        match action {
            ShortcutAction::Emergency => {
                // First, so that none of them shows an overlay again.
                if std::panic::catch_unwind(AssertUnwindSafe(|| self.shell.stop_agents())).is_err()
                {
                    tracing::error!("emergency recovery could not stop the agents");
                }
                let were_visible = self.host.emergency();
                // A second press with everything already hidden must not
                // forget what the first one hid.
                self.remember_hidden(were_visible);
            }
            ShortcutAction::ToggleAll => self.toggle_all(),
            ShortcutAction::NewCapture => self.shell.show_main_window(Some(CAPTURE_SCREEN_PATH)),
            ShortcutAction::ToggleOverlay(id) => {
                let overlays = self.host.overlays();
                if let Some(overlay) = overlays.iter().find(|overlay| overlay.id == id) {
                    self.update(
                        id,
                        OverlayPatch {
                            visible: Some(!overlay.config.visible),
                            ..Default::default()
                        },
                    );
                }
            }
            ShortcutAction::ToggleClickThrough => {
                if let Some(overlay) = self.overlay_under(pointer.as_ref()) {
                    self.update(
                        overlay.id,
                        OverlayPatch {
                            click_through: Some(!overlay.config.click_through),
                            ..Default::default()
                        },
                    );
                }
            }
            ShortcutAction::ToggleFreeze => {
                if let Some(overlay) = self.overlay_under(pointer.as_ref()) {
                    self.update(
                        overlay.id,
                        OverlayPatch {
                            frozen: Some(!overlay.frozen),
                            ..Default::default()
                        },
                    );
                }
            }
        }
    }

    /// The user's overlays. The capture screen's preview is left to that
    /// screen: a shortcut neither shows it nor changes it.
    fn overlays(&self) -> Vec<OverlayInfo> {
        let mut overlays = self.host.overlays();
        overlays.retain(|overlay| !overlay.preview);
        overlays
    }

    fn toggle_all(&mut self) {
        let overlays = self.overlays();
        if overlays.iter().any(is_on_screen) {
            // With them go the ones that wait for their source, or they
            // would turn up while everything is hidden. Privacy mode takes
            // a sensitive overlay off the screen by itself.
            let visible: Vec<OverlayId> = overlays
                .iter()
                .filter(|overlay| overlay.config.visible && !overlay.hidden_by_privacy_mode)
                .map(|overlay| overlay.id)
                .collect();
            self.host.set_visible(&visible, false);
            self.remember_hidden(visible);
            return;
        }
        let mut back = std::mem::take(&mut self.hidden_together);
        back.retain(|id| overlays.iter().any(|overlay| overlay.id == *id));
        if back.is_empty() {
            // Nothing was hidden together, so "show all" means all.
            back = overlays.iter().map(|overlay| overlay.id).collect();
        }
        self.host.set_visible(&back, true);
    }

    /// Adds to the overlays that come back together. They are added, not
    /// put in place of the earlier ones: overlays an earlier press hid are
    /// still hidden when a later press hides one that was shown since.
    fn remember_hidden(&mut self, hidden: Vec<OverlayId>) {
        for id in hidden {
            if !self.hidden_together.contains(&id) {
                self.hidden_together.push(id);
            }
        }
    }

    fn update(&self, id: OverlayId, patch: OverlayPatch) {
        if let Err(error) = self.host.update(id, &patch) {
            tracing::warn!(overlay = id.0, code = ?error.code, "a shortcut could not change an overlay");
        }
    }

    /// The overlay on the screen that the pointer is over. Where several overlap, the newest one,
    /// which is the one most likely on top.
    fn overlay_under(&self, pointer: Option<&Pointer>) -> Option<OverlayInfo> {
        let pointer = pointer?;
        self.overlays()
            .into_iter()
            .filter(|overlay| is_on_screen(overlay) && pointer.is_over(overlay.config.frame))
            .max_by_key(|overlay| overlay.id)
    }
}

/// Whether the user can see the overlay, or could if nothing covered it.
/// Privacy mode takes a sensitive one off the screen without changing the
/// user's own choice, and one opened from a layout is not on it before its
/// source has been found.
fn is_on_screen(overlay: &OverlayInfo) -> bool {
    overlay.config.visible
        && !overlay.hidden_by_privacy_mode
        && overlay.lost_reason != Some(SessionEndReason::NotRestored)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    use ulo_core::engine::fake::{FakeBackend, FakeCall, FakeHandle};
    use ulo_core::engine::{BackendError, CaptureTarget, CreateOverlay};
    use ulo_core::{Rect, Settings};
    use ulo_storage::Storage;

    use super::*;
    use crate::overlays::EngineHost;
    use crate::shortcuts::testing::{FakeHotkeys, storage_hook};

    const WAIT: Duration = Duration::from_secs(10);

    #[derive(Debug, PartialEq, Eq)]
    enum ShellCall {
        Show(Option<String>),
        Recorded(String),
        Exit,
        Restart,
    }

    /// Counts how often the agents were stopped.
    struct RecordingShell(Sender<ShellCall>, Arc<AtomicUsize>);

    impl Shell for RecordingShell {
        fn show_main_window(&self, path: Option<&str>) {
            let _ = self.0.send(ShellCall::Show(path.map(str::to_owned)));
        }

        fn key_recorded(&self, accelerator: &str) {
            let _ = self.0.send(ShellCall::Recorded(accelerator.to_owned()));
        }

        fn exit(&self) {
            let _ = self.0.send(ShellCall::Exit);
        }

        fn restart(&self) {
            let _ = self.0.send(ShellCall::Restart);
        }

        fn stop_agents(&self) {
            self.1.fetch_add(1, Ordering::SeqCst);
        }
    }

    struct Rig {
        queue: ActionQueue,
        host: Arc<EngineHost<FakeBackend>>,
        fake: FakeHandle,
        shortcuts: Arc<ShortcutService>,
        hotkeys: FakeHotkeys,
        shell: Receiver<ShellCall>,
        agents_stopped: Arc<AtomicUsize>,
    }

    impl Rig {
        fn new() -> Self {
            Self::with_recording_limit(RECORDING_LIMIT)
        }

        fn with_recording_limit(recording_limit: Duration) -> Self {
            let mut handle = None;
            let host = EngineHost::start(
                |events| {
                    let backend = FakeBackend::with_sample_sources(events);
                    handle = Some(backend.handle());
                    backend
                },
                &Settings::default(),
                Box::new(|_| {}),
            )
            .expect("start host");
            let hotkeys = FakeHotkeys::default();
            let storage = Arc::new(Mutex::new(Storage::open_in_memory().expect("open")));
            let shortcuts = Arc::new(ShortcutService::start(
                Box::new(hotkeys.clone()),
                storage_hook(storage),
                Box::new(|_| {}),
            ));
            let (calls, shell) = channel();
            let agents_stopped = Arc::default();
            let queue = ActionQueue::start_with(
                host.clone(),
                shortcuts.clone(),
                Box::new(RecordingShell(calls, Arc::clone(&agents_stopped))),
                recording_limit,
            )
            .expect("start actions");
            Self {
                queue,
                host,
                fake: handle.expect("backend"),
                shortcuts,
                hotkeys,
                shell,
                agents_stopped,
            }
        }

        /// A visible overlay at `frame`.
        fn overlay(&self, target: CaptureTarget, frame: Rect, click_through: bool) -> OverlayId {
            let request = CreateOverlay {
                frame: Some(frame),
                click_through: Some(click_through),
                ..CreateOverlay::of(target)
            };
            self.host.create(&request).expect("create").id
        }

        fn run(&self, action: ShortcutAction, pointer: Option<Point>) {
            let pointer = pointer.map(Pointer::at_pixel);
            self.queue.send(Job::Run { action, pointer });
            self.settle();
        }

        fn press(&self, accelerator: &str, pointer: Option<Point>) {
            self.queue.send(Job::Pressed {
                accelerator: accelerator.parse().expect("accelerator"),
                pointer: pointer.map(Pointer::at_pixel),
            });
            self.settle();
        }

        /// Waits until the thread has worked off everything sent so far.
        fn settle(&self) {
            self.queue.send(Job::ShowMainWindow);
            assert_eq!(
                self.shell.recv_timeout(WAIT).expect("the thread answers"),
                ShellCall::Show(None)
            );
        }

        fn visible(&self) -> Vec<OverlayId> {
            self.host
                .overlays()
                .into_iter()
                .filter(|overlay| overlay.config.visible)
                .map(|overlay| overlay.id)
                .collect()
        }

        /// What the backend's windows really are, not what the engine believes.
        fn assert_nothing_visible_or_click_through(&self) {
            for overlay in self.host.overlays() {
                let surface = self.fake.surface(overlay.id).expect("surface");
                assert!(!surface.spec.visible, "{:?} is still visible", overlay.id);
                assert!(
                    !surface.spec.click_through,
                    "{:?} still lets the mouse through",
                    overlay.id
                );
                assert!(!overlay.config.visible && !overlay.config.click_through);
            }
        }
    }

    const A: Rect = Rect::new(0, 0, 400, 300);
    const B: Rect = Rect::new(1000, 0, 400, 300);
    const WINDOW: CaptureTarget = CaptureTarget::window(101);
    const MONITOR: CaptureTarget = CaptureTarget::monitor(1);

    #[test]
    fn emergency_leaves_no_overlay_visible_or_click_through() {
        let rig = Rig::new();
        let first = rig.overlay(WINDOW, A, true);
        let second = rig.overlay(MONITOR, B, false);
        let third = rig.overlay(WINDOW, B, true);
        // Hidden but click-through: it must become solid as well.
        rig.host.set_visible(&[third], false);

        rig.press("Ctrl+Alt+Shift+Backspace", None);
        rig.assert_nothing_visible_or_click_through();
        assert_eq!(rig.host.overlays().len(), 3, "nothing is closed");
        assert_eq!(rig.agents_stopped.load(Ordering::SeqCst), 1);
        // Hidden overlays cost nothing: no session is asked for frames.
        for session in rig.fake.sessions() {
            assert_eq!(session.tuning.demand, None);
        }

        // "Show all" brings back what the emergency hid, still solid.
        rig.run(ShortcutAction::ToggleAll, None);
        assert_eq!(rig.visible(), [first, second]);
        for overlay in rig.host.overlays() {
            assert!(!overlay.config.click_through);
        }
    }

    #[test]
    fn emergency_works_when_the_backend_fails() {
        let rig = Rig::new();
        let stubborn = rig.overlay(WINDOW, A, true);
        let other = rig.overlay(MONITOR, B, true);

        // The combined change fails for the first overlay; the two single
        // changes then go through.
        rig.fake
            .fail_next(FakeCall::Apply, BackendError::Failed("once".into()));
        rig.run(ShortcutAction::Emergency, None);
        rig.assert_nothing_visible_or_click_through();
        assert_eq!(rig.host.overlays().len(), 2);

        // Now nothing can be changed at all: the overlay is closed rather
        // than left on the screen letting clicks through.
        rig.host.set_visible(&[stubborn, other], true);
        let through = OverlayPatch {
            click_through: Some(true),
            ..Default::default()
        };
        rig.host.update(stubborn, &through).expect("update");
        for _ in 0..8 {
            rig.fake
                .fail_next(FakeCall::Apply, BackendError::Failed("always".into()));
        }
        rig.run(ShortcutAction::Emergency, None);
        rig.assert_nothing_visible_or_click_through();
        assert!(
            rig.host
                .overlays()
                .iter()
                .all(|overlay| overlay.id != stubborn),
            "an overlay that cannot be hidden is closed"
        );
    }

    #[test]
    fn shortcuts_leave_the_capture_preview_alone() {
        let rig = Rig::new();
        let request = CreateOverlay {
            frame: Some(A),
            click_through: Some(true),
            visible: Some(false),
            preview: Some(true),
            ..CreateOverlay::of(MONITOR)
        };
        let preview = rig.host.create(&request).expect("create").id;
        let inside = Point {
            x: A.x + 10,
            y: A.y + 10,
        };

        // With nothing else there, "show all" must not bring it up.
        rig.run(ShortcutAction::ToggleAll, None);
        assert_eq!(rig.visible(), []);
        let show = OverlayPatch {
            visible: Some(true),
            ..Default::default()
        };
        rig.host.update(preview, &show).expect("update");
        rig.run(ShortcutAction::ToggleClickThrough, Some(inside));
        rig.run(ShortcutAction::ToggleFreeze, Some(inside));
        let shown = &rig.host.overlays()[0];
        assert!(shown.config.click_through && !shown.frozen);

        // An emergency takes it off the screen for good.
        rig.run(ShortcutAction::Emergency, None);
        rig.run(ShortcutAction::ToggleAll, None);
        assert!(rig.host.overlays().is_empty());
    }

    #[test]
    fn emergency_hides_the_others_when_one_window_panics() {
        let rig = Rig::new();
        let broken = rig.overlay(WINDOW, A, true);
        let other = rig.overlay(MONITOR, B, true);
        rig.fake.panic_next(FakeCall::Apply);
        rig.run(ShortcutAction::Emergency, None);
        rig.assert_nothing_visible_or_click_through();
        // It went well when the window was asked again.
        let left: Vec<OverlayId> = rig.host.overlays().iter().map(|info| info.id).collect();
        assert_eq!(left, [broken, other]);
    }

    #[test]
    fn emergency_closes_only_what_it_could_not_hide() {
        let rig = Rig::new();
        rig.overlay(WINDOW, A, true);
        // Its window is hidden already when this goes wrong.
        rig.fake.panic_next(FakeCall::Tune);
        rig.run(ShortcutAction::Emergency, None);
        rig.assert_nothing_visible_or_click_through();
        assert_eq!(rig.host.overlays().len(), 1);
        for session in rig.fake.sessions() {
            assert_eq!(session.tuning.demand, None);
        }

        // The window cannot be hidden, and closing it goes wrong, too.
        rig.run(ShortcutAction::ToggleAll, None);
        assert_eq!(rig.visible().len(), 1);
        for _ in 0..20 {
            let refusal = BackendError::Failed("always".into());
            rig.fake.fail_next(FakeCall::Apply, refusal);
        }
        rig.fake.panic_next(FakeCall::Disconnect);
        rig.run(ShortcutAction::Emergency, None);
        assert!(rig.host.overlays().is_empty());
        let stats = rig.fake.stats();
        assert_eq!((stats.live_sessions, stats.live_surfaces), (0, 0));
    }

    #[test]
    fn a_second_emergency_does_not_forget_what_the_first_hid() {
        let rig = Rig::new();
        let first = rig.overlay(WINDOW, A, false);
        let second = rig.overlay(MONITOR, B, false);
        rig.host.set_visible(&[second], false);

        rig.run(ShortcutAction::Emergency, None);
        rig.run(ShortcutAction::Emergency, None);
        rig.run(ShortcutAction::ToggleAll, None);
        assert_eq!(
            rig.visible(),
            [first],
            "the overlay hidden by hand stays hidden"
        );
    }

    #[test]
    fn overlays_hidden_by_an_earlier_press_come_back_too() {
        let rig = Rig::new();
        let first = rig.overlay(WINDOW, A, false);
        let second = rig.overlay(MONITOR, B, false);
        let third = rig.overlay(WINDOW, B, false);

        rig.run(ShortcutAction::ToggleAll, None);
        // One is shown by hand, then everything is hidden again.
        rig.host.set_visible(&[first], true);
        rig.run(ShortcutAction::ToggleAll, None);
        assert_eq!(rig.visible(), []);
        rig.run(ShortcutAction::ToggleAll, None);
        assert_eq!(rig.visible(), [first, second, third]);

        // The same after emergency recovery.
        rig.run(ShortcutAction::Emergency, None);
        rig.host.set_visible(&[second], true);
        rig.run(ShortcutAction::Emergency, None);
        rig.run(ShortcutAction::ToggleAll, None);
        assert_eq!(rig.visible(), [first, second, third]);

        // An overlay shown and then hidden by hand stays the user's.
        rig.run(ShortcutAction::ToggleAll, None);
        rig.host.set_visible(&[second], true);
        rig.queue.send(Job::OverlaysChanged);
        rig.settle();
        rig.host.set_visible(&[second], false);
        rig.queue.send(Job::OverlaysChanged);
        rig.settle();
        rig.host.set_visible(&[first], true);
        rig.run(ShortcutAction::ToggleAll, None);
        rig.run(ShortcutAction::ToggleAll, None);
        assert_eq!(rig.visible(), [first, third]);
    }

    #[test]
    fn toggle_all_hides_then_restores_the_same_overlays() {
        let rig = Rig::new();
        let first = rig.overlay(WINDOW, A, false);
        let second = rig.overlay(MONITOR, B, false);
        let third = rig.overlay(WINDOW, B, false);
        rig.host.set_visible(&[second], false);

        rig.press("Ctrl+Alt+Shift+H", None);
        assert_eq!(rig.visible(), []);
        rig.host.close(third).expect("close");
        rig.queue.send(Job::OverlaysChanged);
        rig.press("Ctrl+Alt+Shift+H", None);
        assert_eq!(rig.visible(), [first]);

        // With everything hidden by hand, "show all" shows all.
        rig.host.set_visible(&[first], false);
        rig.run(ShortcutAction::ToggleAll, None);
        assert_eq!(rig.visible(), [first, second]);
    }

    #[test]
    fn an_overlay_hidden_by_privacy_mode_is_not_on_the_screen_for_shortcuts() {
        let rig = Rig::new();
        let below = rig.overlay(WINDOW, A, false);
        // Newer, on the same spot, and sensitive.
        let private = rig.overlay(MONITOR, A, false);
        let sensitive = OverlayPatch {
            sensitive: Some(true),
            ..Default::default()
        };
        rig.host.update(private, &sensitive).expect("update");
        rig.host.set_privacy_mode(true).expect("privacy mode");
        let click_through = |id: OverlayId| {
            let overlays = rig.host.overlays();
            let overlay = overlays.iter().find(|overlay| overlay.id == id);
            overlay.expect("overlay").config.click_through
        };

        // The pointer is over the overlay that is really there.
        let inside = Point {
            x: A.x + 10,
            y: A.y + 10,
        };
        rig.run(ShortcutAction::ToggleClickThrough, Some(inside));
        assert!(click_through(below));
        assert!(!click_through(private));

        // "Hide all" hides what is on the screen, and the next press brings
        // it back, although the hidden one counts as visible to its owner.
        rig.run(ShortcutAction::ToggleAll, None);
        assert_eq!(rig.visible(), [private]);
        rig.run(ShortcutAction::ToggleAll, None);
        assert_eq!(rig.visible(), [below, private]);
    }

    #[test]
    fn an_overlay_that_waits_for_its_source_is_not_acted_on_as_if_it_were_there() {
        let rig = Rig::new();
        let frame = Rect::new(100, 100, 400, 300);
        let shown = rig.overlay(CaptureTarget::monitor(1), frame, false);
        let mut missing = rig.host.describe_for_saving(&[shown]).expect("describe");
        missing[0].source.stable_key = "gone".into();
        let opened = rig.host.restore(missing, false).expect("restore");
        let waiting = opened[0].as_ref().expect("opened").id;

        // The newest one there, but not on the screen.
        rig.run(
            ShortcutAction::ToggleClickThrough,
            Some(Point { x: 200, y: 200 }),
        );
        let through = |id: OverlayId| {
            let overlays = rig.host.overlays();
            let overlay = overlays.iter().find(|overlay| overlay.id == id);
            overlay.expect("overlay").config.click_through
        };
        assert!(through(shown));
        assert!(!through(waiting));

        // It is hidden with the others, or it would turn up on its own.
        rig.run(ShortcutAction::ToggleAll, None);
        assert_eq!(rig.visible(), []);
        rig.run(ShortcutAction::ToggleAll, None);
        assert_eq!(rig.visible(), [shown, waiting]);

        // Alone, there is nothing on the screen to hide.
        rig.host.set_visible(&[shown], false);
        rig.run(ShortcutAction::ToggleAll, None);
        assert!(rig.visible().contains(&shown));
    }

    #[test]
    fn the_pointer_picks_the_overlay_for_click_through_and_freeze() {
        let rig = Rig::new();
        let first = rig.overlay(WINDOW, A, false);
        let second = rig.overlay(MONITOR, B, false);
        let on_top = rig.overlay(WINDOW, Rect::new(300, 200, 400, 300), false);
        let state = |id: OverlayId| {
            let overlays = rig.host.overlays();
            let overlay = overlays
                .iter()
                .find(|overlay| overlay.id == id)
                .expect("overlay");
            (overlay.config.click_through, overlay.frozen)
        };

        rig.press("Ctrl+Alt+Shift+T", Some(Point { x: 10, y: 10 }));
        assert_eq!(state(first), (true, false));
        assert_eq!(state(second), (false, false));
        // A click-through overlay is still found, to switch it back.
        rig.press("Ctrl+Alt+Shift+T", Some(Point { x: 10, y: 10 }));
        assert_eq!(state(first), (false, false));

        rig.press("Ctrl+Alt+Shift+F", Some(Point { x: 1399, y: 299 }));
        assert_eq!(state(second), (false, true));
        rig.press("Ctrl+Alt+Shift+F", Some(Point { x: 1399, y: 299 }));
        assert_eq!(state(second), (false, false));

        // Where two overlap, the newer one. The far edge is outside.
        rig.press("Ctrl+Alt+Shift+F", Some(Point { x: 350, y: 250 }));
        assert_eq!((state(first).1, state(on_top).1), (false, true));
        rig.press("Ctrl+Alt+Shift+T", Some(Point { x: 1400, y: 300 }));
        rig.press("Ctrl+Alt+Shift+T", Some(Point { x: -5, y: 10 }));
        rig.press("Ctrl+Alt+Shift+T", None);
        assert_eq!(state(second), (false, false));
        assert_eq!(state(first), (false, false));

        // A hidden overlay is not under the pointer.
        rig.host.set_visible(&[first], false);
        rig.press("Ctrl+Alt+Shift+T", Some(Point { x: 10, y: 10 }));
        assert_eq!(state(first), (false, false));
    }

    #[test]
    fn an_overlay_shortcut_toggles_that_overlay_until_it_is_closed() {
        let rig = Rig::new();
        let first = rig.overlay(WINDOW, A, false);
        let second = rig.overlay(MONITOR, B, false);
        rig.shortcuts
            .set(
                ShortcutAction::ToggleOverlay(second),
                Some("Alt+2".parse().expect("accelerator")),
                false,
            )
            .expect("set");

        rig.press("Alt+2", None);
        assert_eq!(rig.visible(), [first]);
        rig.press("Alt+2", None);
        assert_eq!(rig.visible(), [first, second]);

        rig.host.close(second).expect("close");
        rig.queue.send(Job::OverlaysChanged);
        rig.press("Alt+2", None);
        assert_eq!(rig.visible(), [first]);
        assert!(!rig.hotkeys.registered().contains(&"Alt+2".to_owned()));
        assert_eq!(rig.shortcuts.list().len(), 5);
    }

    #[test]
    fn new_capture_opens_the_capture_screen_and_unknown_keys_do_nothing() {
        let rig = Rig::new();
        rig.queue.send(Job::Pressed {
            accelerator: "Ctrl+Alt+Shift+N".parse().expect("accelerator"),
            pointer: None,
        });
        assert_eq!(
            rig.shell.recv_timeout(WAIT).expect("shown"),
            ShellCall::Show(Some("/capture".into()))
        );
        rig.press("F9", None);
        assert!(rig.shell.try_recv().is_err());
    }

    #[test]
    fn while_the_editor_records_a_press_goes_to_it_and_runs_nothing() {
        let rig = Rig::new();
        let overlay = rig.overlay(WINDOW, A, true);
        let press = |accelerator: &str| {
            rig.queue.send(Job::Pressed {
                accelerator: accelerator.parse().expect("accelerator"),
                pointer: None,
            });
        };

        rig.queue.send(Job::Recording(true));
        press("Ctrl+Alt+Shift+H");
        press("Ctrl+Alt+Shift+Backspace");
        for expected in ["Ctrl+Alt+Shift+H", "Ctrl+Alt+Shift+Backspace"] {
            assert_eq!(
                rig.shell.recv_timeout(WAIT).expect("recorded"),
                ShellCall::Recorded(expected.into())
            );
        }
        rig.settle();
        assert_eq!(rig.visible(), [overlay], "nothing ran");

        // The tray does not go through the keyboard and still works.
        rig.run(ShortcutAction::Emergency, None);
        rig.assert_nothing_visible_or_click_through();

        rig.queue.send(Job::Recording(false));
        rig.press("Ctrl+Alt+Shift+H", None);
        assert_eq!(rig.visible(), [overlay], "the shortcuts work again");
    }

    #[test]
    fn what_an_agent_hid_comes_back_without_the_overlays_the_user_hid() {
        let rig = Rig::new();
        let shown = rig.overlay(WINDOW, A, true);
        let hidden = rig.overlay(WINDOW, B, true);
        rig.host.set_visible(&[hidden], false);
        rig.host.set_visible(&[shown], false);
        rig.queue.send(Job::Hidden(vec![shown]));
        rig.run(ShortcutAction::ToggleAll, None);
        rig.settle();
        let visible = |id| {
            let overlays = rig.host.overlays();
            let overlay = overlays.iter().find(|overlay| overlay.id == id);
            overlay.expect("open").config.visible
        };
        assert!(visible(shown));
        assert!(!visible(hidden));
    }

    #[test]
    fn recording_ends_by_itself() {
        let rig = Rig::with_recording_limit(Duration::from_millis(30));
        rig.overlay(WINDOW, A, true);
        rig.queue.send(Job::Recording(true));
        rig.settle();
        std::thread::sleep(Duration::from_millis(60));
        // The editor never said it was done, and the emergency keys work.
        rig.press("Ctrl+Alt+Shift+Backspace", None);
        rig.assert_nothing_visible_or_click_through();
    }

    #[test]
    fn the_thread_survives_an_action_that_panics() {
        struct PanickingShell(Sender<ShellCall>);
        impl Shell for PanickingShell {
            fn show_main_window(&self, path: Option<&str>) {
                assert!(path.is_none(), "boom");
                let _ = self.0.send(ShellCall::Show(None));
            }
            fn key_recorded(&self, _accelerator: &str) {}
            fn exit(&self) {}
            fn restart(&self) {}
            fn stop_agents(&self) {
                panic!("boom");
            }
        }
        let rig = Rig::new();
        let (calls, shell) = channel();
        let queue = ActionQueue::start(
            rig.host.clone(),
            rig.shortcuts.clone(),
            Box::new(PanickingShell(calls)),
        )
        .expect("start");
        rig.overlay(WINDOW, A, true);

        queue.send(Job::Run {
            action: ShortcutAction::NewCapture,
            pointer: None,
        });
        queue.send(Job::Run {
            action: ShortcutAction::Emergency,
            pointer: None,
        });
        queue.send(Job::ShowMainWindow);
        assert_eq!(
            shell.recv_timeout(WAIT).expect("alive"),
            ShellCall::Show(None)
        );
        rig.assert_nothing_visible_or_click_through();
    }

    #[test]
    fn quit_and_restart_close_every_overlay_before_the_process_ends() {
        for (job, end) in [
            (Job::Quit, ShellCall::Exit),
            (Job::Restart, ShellCall::Restart),
        ] {
            let rig = Rig::new();
            rig.overlay(WINDOW, A, false);
            rig.overlay(MONITOR, B, false);
            rig.queue.send(job);
            assert_eq!(rig.shell.recv_timeout(WAIT).expect("the end"), end);
            let stats = rig.fake.stats();
            assert_eq!((stats.live_sessions, stats.live_surfaces), (0, 0));
            // Later jobs go nowhere and do not panic.
            rig.queue.send(Job::ShowMainWindow);
        }
    }
}
