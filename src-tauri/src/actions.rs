//! What a shortcut or a tray item does, run on one worker thread.
//!
//! Shortcut and tray handlers are called on the main thread, and the capture
//! engine must never be called from there: a backend may be waiting for the
//! main thread at that moment. So a handler only puts a [`Job`] into the
//! queue and returns. The thread sleeps while the queue is empty.
//!
//! Nothing here needs the webview: emergency recovery works while the main
//! window is closed, busy or gone.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};

use ulo_core::Point;
use ulo_core::engine::{OverlayId, OverlayInfo, OverlayPatch};
use ulo_core::ipc::CAPTURE_SCREEN_PATH;
use ulo_core::shortcuts::{Accelerator, ShortcutAction};

use crate::overlays::OverlayService;
use crate::shortcuts::ShortcutService;

/// The parts of the desktop shell the actions use. The app implements it on
/// its window and event loop; tests record the calls.
pub trait Shell: Send {
    /// Brings the main window to the front, on the screen at `path` if given.
    fn show_main_window(&self, path: Option<&str>);
    /// Ends the process. Every overlay is already closed.
    fn exit(&self);
}

/// One piece of work for the actions thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    /// A registered key combination was pressed, with the pointer at
    /// `pointer` in desktop pixels.
    Pressed {
        accelerator: Accelerator,
        pointer: Option<Point>,
    },
    /// Runs an action directly, as the tray menu does.
    Run {
        action: ShortcutAction,
        pointer: Option<Point>,
    },
    ShowMainWindow,
    /// The overlays that exist now, after any of them changed.
    OverlaysChanged(Vec<OverlayId>),
    /// Closes every overlay, then ends the process.
    Quit,
}

/// The queue's sending end, kept as app state.
#[derive(Debug)]
pub struct ActionQueue {
    sender: Mutex<Sender<Job>>,
}

impl ActionQueue {
    /// Starts the actions thread. It ends after [`Job::Quit`], or when the
    /// queue is dropped.
    pub fn start(
        host: Arc<dyn OverlayService>,
        shortcuts: Arc<ShortcutService>,
        shell: Box<dyn Shell>,
    ) -> std::io::Result<Self> {
        let (sender, receiver) = mpsc::channel();
        let mut actions = Actions {
            host,
            shortcuts,
            shell,
            hidden_together: Vec::new(),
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

struct Actions {
    host: Arc<dyn OverlayService>,
    shortcuts: Arc<ShortcutService>,
    shell: Box<dyn Shell>,
    /// The overlays the last "hide all" or emergency recovery took off the
    /// screen, so "show all" brings back those and not ones the user had
    /// hidden one by one before.
    hidden_together: Vec<OverlayId>,
}

impl Actions {
    fn run(&mut self, jobs: &Receiver<Job>) {
        while let Ok(job) = jobs.recv() {
            match job {
                Job::Pressed {
                    accelerator,
                    pointer,
                } => {
                    // Looked up here and not in the handler: the answer may
                    // have changed while the press waited in the queue.
                    if let Some(action) = self.shortcuts.action_for(accelerator) {
                        self.perform(action, pointer);
                    }
                }
                Job::Run { action, pointer } => self.perform(action, pointer),
                Job::ShowMainWindow => self.shell.show_main_window(None),
                Job::OverlaysChanged(existing) => {
                    self.hidden_together.retain(|id| existing.contains(id));
                    self.shortcuts.retain_overlays(&existing);
                }
                Job::Quit => {
                    self.host.shutdown();
                    self.shell.exit();
                    return;
                }
            }
        }
    }

    fn perform(&mut self, action: ShortcutAction, pointer: Option<Point>) {
        match action {
            ShortcutAction::Emergency => {
                let were_visible = self.host.emergency();
                // A second press with everything already hidden must not
                // forget what the first one hid.
                if !were_visible.is_empty() {
                    self.hidden_together = were_visible;
                }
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
                if let Some(overlay) = self.overlay_under(pointer) {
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
                if let Some(overlay) = self.overlay_under(pointer) {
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

    fn toggle_all(&mut self) {
        let overlays = self.host.overlays();
        let visible: Vec<OverlayId> = overlays
            .iter()
            .filter(|overlay| overlay.config.visible)
            .map(|overlay| overlay.id)
            .collect();
        if !visible.is_empty() {
            self.host.set_visible(&visible, false);
            self.hidden_together = visible;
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

    fn update(&self, id: OverlayId, patch: OverlayPatch) {
        if let Err(error) = self.host.update(id, &patch) {
            tracing::warn!(overlay = id.0, code = ?error.code, "a shortcut could not change an overlay");
        }
    }

    /// The visible overlay the pointer is over. Where several overlap, the
    /// newest one, which is the one most likely on top.
    fn overlay_under(&self, pointer: Option<Point>) -> Option<OverlayInfo> {
        let pointer = pointer?;
        self.host
            .overlays()
            .into_iter()
            .filter(|overlay| overlay.config.visible && contains(overlay, pointer))
            .max_by_key(|overlay| overlay.id)
    }
}

fn contains(overlay: &OverlayInfo, point: Point) -> bool {
    let frame = overlay.config.frame;
    let (x, y) = (i64::from(point.x), i64::from(point.y));
    let (left, top) = (i64::from(frame.x), i64::from(frame.y));
    x >= left && y >= top && x < left + i64::from(frame.width) && y < top + i64::from(frame.height)
}

#[cfg(test)]
mod tests {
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
        Exit,
    }

    struct RecordingShell(Sender<ShellCall>);

    impl Shell for RecordingShell {
        fn show_main_window(&self, path: Option<&str>) {
            let _ = self.0.send(ShellCall::Show(path.map(str::to_owned)));
        }

        fn exit(&self) {
            let _ = self.0.send(ShellCall::Exit);
        }
    }

    struct Rig {
        queue: ActionQueue,
        host: Arc<EngineHost<FakeBackend>>,
        fake: FakeHandle,
        shortcuts: Arc<ShortcutService>,
        hotkeys: FakeHotkeys,
        shell: Receiver<ShellCall>,
    }

    impl Rig {
        fn new() -> Self {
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
            let queue = ActionQueue::start(
                host.clone(),
                shortcuts.clone(),
                Box::new(RecordingShell(calls)),
            )
            .expect("start actions");
            Self {
                queue,
                host,
                fake: handle.expect("backend"),
                shortcuts,
                hotkeys,
                shell,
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
            self.queue.send(Job::Run { action, pointer });
            self.settle();
        }

        fn press(&self, accelerator: &str, pointer: Option<Point>) {
            self.queue.send(Job::Pressed {
                accelerator: accelerator.parse().expect("accelerator"),
                pointer,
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
    fn toggle_all_hides_then_restores_the_same_overlays() {
        let rig = Rig::new();
        let first = rig.overlay(WINDOW, A, false);
        let second = rig.overlay(MONITOR, B, false);
        let third = rig.overlay(WINDOW, B, false);
        rig.host.set_visible(&[second], false);

        rig.press("Ctrl+Alt+Shift+H", None);
        assert_eq!(rig.visible(), []);
        rig.host.close(third).expect("close");
        rig.queue.send(Job::OverlaysChanged(vec![first, second]));
        rig.press("Ctrl+Alt+Shift+H", None);
        assert_eq!(rig.visible(), [first]);

        // With everything hidden by hand, "show all" shows all.
        rig.host.set_visible(&[first], false);
        rig.run(ShortcutAction::ToggleAll, None);
        assert_eq!(rig.visible(), [first, second]);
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
        rig.queue.send(Job::OverlaysChanged(vec![first]));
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
    fn quit_closes_every_overlay_before_the_process_ends() {
        let rig = Rig::new();
        rig.overlay(WINDOW, A, false);
        rig.overlay(MONITOR, B, false);
        rig.queue.send(Job::Quit);
        assert_eq!(rig.shell.recv_timeout(WAIT).expect("exit"), ShellCall::Exit);
        let stats = rig.fake.stats();
        assert_eq!((stats.live_sessions, stats.live_surfaces), (0, 0));
        // Later jobs go nowhere and do not panic.
        rig.queue.send(Job::ShowMainWindow);
    }
}
