//! Runs the capture engine for the app: one lock around it, a thread that
//! feeds it what the backend reports, and the hook that tells the frontend
//! when the overlays changed. No overlay logic lives here; that is
//! `ulo_core::engine`.

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use ulo_core::desktop::DesktopLayout;
use ulo_core::engine::{
    BackendError, BackendEvent, CaptureBackend, CaptureTarget, CreateOverlay, Engine, EngineError,
    EngineSettings, EventSink, OverlayConfig, OverlayId, OverlayInfo, OverlayPatch,
    PermissionState, RecoverySchedule, SourceCandidate, SourceList,
};
use ulo_core::ipc::{CaptureStatus, CommandError, ErrorCode};
use ulo_core::plan::Capabilities;
use ulo_core::{Rect, Settings};

use crate::licensing::needs_pro;

/// Called with every overlay after any of them changed.
pub type Notifier = Box<dyn Fn(&[OverlayInfo]) + Send + Sync>;

/// What the commands need from the engine, without naming the backend it
/// runs on. The app registers the platform's backend and tests register the
/// fake one, and the commands are the same code for both.
///
/// Nothing here may be called from the main thread: a backend is allowed to
/// wait for the main thread, which would then wait for itself. Commands that
/// use it are declared `#[tauri::command(async)]`, which runs them on a
/// worker thread.
pub trait OverlayService: Send + Sync {
    fn status(&self) -> CaptureStatus;
    fn request_permission(&self) -> PermissionState;
    fn request_input_permission(&self) -> PermissionState;
    fn sources(&self) -> Result<SourceList, CommandError>;
    fn overlays(&self) -> Vec<OverlayInfo>;
    fn create(&self, request: &CreateOverlay) -> Result<OverlayInfo, CommandError>;
    fn update(&self, id: OverlayId, patch: &OverlayPatch) -> Result<OverlayInfo, CommandError>;
    fn close(&self, id: OverlayId) -> Result<(), CommandError>;
    /// Takes over changed user settings.
    fn apply_settings(&self, settings: &Settings);
    /// Takes what the user's version of the app includes, see
    /// [`Engine::set_plan`].
    fn set_plan(&self, plan: Capabilities);
    /// Whether privacy mode is on: overlays marked sensitive are hidden.
    fn privacy_mode(&self) -> bool;
    /// Switches privacy mode and returns what it is then. Fails when it is on
    /// but could not hide every overlay it is for.
    fn set_privacy_mode(&self, on: bool) -> Result<bool, CommandError>;
    /// Moves every overlay that is on no monitor any more back onto one.
    /// Returns whether any had to be moved.
    fn bring_on_screen(&self) -> Result<bool, CommandError>;
    /// The monitors, and what of them is free for overlays.
    fn desktop(&self) -> Result<DesktopLayout, CommandError>;
    /// Where [`create`](Self::create) puts an overlay now.
    fn frame_for_new(&self, request: &CreateOverlay) -> Result<Rect, CommandError>;
    /// Emergency recovery: turns click-through and interactive mode off for
    /// every overlay and hides it, in one step that nothing else can interleave with. An
    /// overlay that cannot be brought into that state is closed, so that
    /// afterwards no overlay is visible or lets the mouse through, whatever
    /// went wrong. Returns the overlays that were visible before.
    fn emergency(&self) -> Vec<OverlayId>;
    /// Shows or hides the named overlays and announces the result once.
    /// Overlays that no longer exist are skipped.
    fn set_visible(&self, ids: &[OverlayId], visible: bool);
    /// The overlays as a layout keeps them, in the order of `ids`.
    fn describe_for_saving(&self, ids: &[OverlayId]) -> Result<Vec<OverlayConfig>, CommandError>;
    /// Opens saved overlays and, with `replace`, closes the ones that were
    /// open. The results are in the order of `configs`, `None` for one that
    /// could not be opened. Fails, and leaves what was open as it is, when
    /// none could.
    fn restore(
        &self,
        configs: Vec<OverlayConfig>,
        replace: bool,
    ) -> Result<Vec<Option<OverlayInfo>>, CommandError>;
    /// While `hold` is on, no overlay that lost its source comes back by
    /// itself. See [`Engine::hold_sources`].
    fn hold_sources(&self, hold: bool);
    /// The sources the user can pick for an overlay that lost its own, the
    /// likeliest first.
    fn recovery_candidates(&self, id: OverlayId) -> Result<Vec<SourceCandidate>, CommandError>;
    /// Gives a lost overlay the source the user picked, or with `None` its
    /// own one, if that is there beyond doubt.
    fn reconnect(
        &self,
        id: OverlayId,
        target: Option<CaptureTarget>,
    ) -> Result<OverlayInfo, CommandError>;
    /// Closes every overlay and stops every capture, without announcing it.
    /// Called before the process exits, so that captures end cleanly.
    fn shutdown(&self);
}

/// How long quitting waits for a source that is slow to take the end of a
/// click on an interactive overlay.
const INPUT_GRACE: Duration = Duration::from_secs(2);

/// What wakes the engine's thread.
enum Wake {
    Backend(BackendEvent),
    /// A command changed what there is to look for.
    Look,
}

/// The engine and what connects it to the rest of the app.
pub struct EngineHost<B: CaptureBackend> {
    engine: Mutex<Engine<B>>,
    notify: Notifier,
    wake: Sender<Wake>,
}

impl<B: CaptureBackend> std::fmt::Debug for EngineHost<B> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EngineHost").finish_non_exhaustive()
    }
}

impl<B: CaptureBackend + 'static> EngineHost<B> {
    /// Builds the backend with `create_backend`, wraps it in an engine and
    /// starts the thread that handles the backend's events and looks for lost
    /// sources. The thread sleeps until an event arrives or a look is due,
    /// and ends when the host is dropped.
    pub fn start(
        create_backend: impl FnOnce(EventSink) -> B,
        settings: &Settings,
        notify: Notifier,
    ) -> std::io::Result<Arc<Self>> {
        let (sender, receiver) = mpsc::channel();
        let events = sender.clone();
        let sink = EventSink::new(move |event| {
            // The receiver is only gone while the app shuts down.
            let _ = events.send(Wake::Backend(event));
        });
        let host = Arc::new(Self {
            engine: Mutex::new(Engine::new(create_backend(sink), settings.into())),
            notify,
            wake: sender,
        });
        let weak = Arc::downgrade(&host);
        std::thread::Builder::new()
            .name("ulo-engine-events".into())
            .spawn(move || Self::pump_events(&receiver, &weak))?;
        Ok(host)
    }

    fn pump_events(receiver: &Receiver<Wake>, host: &Weak<Self>) {
        let started = Instant::now();
        let mut schedule = RecoverySchedule::new();
        loop {
            let wake = match schedule.wait(started.elapsed()) {
                None => receiver.recv().map_err(|_| RecvTimeoutError::Disconnected),
                // A look that is due is not put off by a row of events.
                Some(Duration::ZERO) => Err(RecvTimeoutError::Timeout),
                Some(wait) => receiver.recv_timeout(wait),
            };
            // The senders belong to the host and its backend.
            let Some(host) = host.upgrade() else {
                return;
            };
            if matches!(wake, Err(RecvTimeoutError::Disconnected)) {
                return;
            }
            // One event that goes wrong must not end the thread: nobody
            // would hear of a lost source any more.
            let handled = catch_unwind(AssertUnwindSafe(|| {
                host.handle(wake, &mut schedule, started);
            }));
            if handled.is_err() {
                tracing::error!("an event of the capture engine could not be handled");
                // Some of it may have happened. This can go wrong for the
                // same reason.
                let _ = catch_unwind(AssertUnwindSafe(|| {
                    let engine = host.engine();
                    schedule.update(engine.recovery_wanted(), started.elapsed());
                    (host.notify)(&engine.overlays());
                }));
                // Whatever is left to look for, not at once again: that may
                // be what went wrong.
                schedule.looked(started.elapsed());
            }
        }
    }

    /// Takes in what woke the engine's thread. A timeout means that a look
    /// for lost sources is due.
    fn handle(
        &self,
        wake: Result<Wake, RecvTimeoutError>,
        schedule: &mut RecoverySchedule,
        started: Instant,
    ) {
        let mut engine = self.engine();
        let changed = match wake {
            Ok(Wake::Backend(event)) => engine.handle_event(event),
            Ok(Wake::Look) => false,
            Err(_) => {
                let changed = engine.recover();
                schedule.looked(started.elapsed());
                changed
            }
        };
        if changed {
            (self.notify)(&engine.overlays());
        }
        schedule.update(engine.recovery_wanted(), started.elapsed());
    }

    /// Locks the engine. A panic in one command must not take every overlay
    /// down with it, so a poisoned lock is recovered instead of propagated.
    fn engine(&self) -> MutexGuard<'_, Engine<B>> {
        self.engine.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs a change and tells the frontend the new list before anyone else
    /// can change it again. A change that failed is normally not announced,
    /// because nothing happened; but when it failed half way and left an
    /// overlay different (it lost its source while being moved), the
    /// frontend must hear of that too. The same goes for one that panics.
    fn change<T>(
        &self,
        change: impl FnOnce(&mut Engine<B>) -> Result<T, EngineError>,
    ) -> Result<T, CommandError> {
        let mut engine = self.engine();
        let before = engine.overlays();
        let wanted = engine.recovery_wanted();
        let result = catch_unwind(AssertUnwindSafe(|| change(&mut engine)));
        let after = engine.overlays();
        self.look_if_changed(&engine, wanted);
        if matches!(result, Ok(Ok(_))) || after != before {
            (self.notify)(&after);
        }
        result
            .unwrap_or_else(|panic| resume_unwind(panic))
            .map_err(engine_error)
    }

    /// Tells the engine's thread when there is something new to look for, or
    /// nothing any more.
    fn look_if_changed(&self, engine: &Engine<B>, before: Option<u64>) {
        if engine.recovery_wanted() != before {
            let _ = self.wake.send(Wake::Look);
        }
    }

    /// Runs several changes as one and tells the frontend the new list once,
    /// if anything is different afterwards.
    fn batch(&self, work: impl FnOnce(&mut Engine<B>)) {
        let mut engine = self.engine();
        let before = engine.overlays();
        let wanted = engine.recovery_wanted();
        let result = catch_unwind(AssertUnwindSafe(|| work(&mut engine)));
        let after = engine.overlays();
        self.look_if_changed(&engine, wanted);
        if after != before {
            (self.notify)(&after);
        }
        if let Err(panic) = result {
            resume_unwind(panic);
        }
    }
}

/// Whether an overlay is invisible, solid to the mouse and cut off from its
/// source's input, or closed.
fn is_safe<B: CaptureBackend>(engine: &Engine<B>, id: OverlayId) -> bool {
    engine
        .overlay(id)
        .map(|overlay| {
            !overlay.config.visible && !overlay.config.click_through && !overlay.interactive
        })
        .unwrap_or(true)
}

/// Hides an overlay and makes it solid.
fn hide_and_make_solid<B: CaptureBackend>(engine: &mut Engine<B>, id: OverlayId) {
    let solid = OverlayPatch {
        click_through: Some(false),
        interactive: Some(false),
        ..Default::default()
    };
    let hidden = OverlayPatch {
        visible: Some(false),
        ..Default::default()
    };
    let both = OverlayPatch {
        visible: Some(false),
        ..solid.clone()
    };
    // A patch takes effect as a whole or not at all, so when the two changes
    // fail together each one is still tried on its own.
    if engine.update_overlay(id, &both).is_err() {
        for patch in [&solid, &hidden] {
            if let Err(error) = engine.update_overlay(id, patch) {
                tracing::error!(overlay = id.0, %error, "emergency recovery could not change an overlay");
            }
        }
    }
}

/// Sees to it that [`is_safe`] holds, whatever goes wrong. An overlay that
/// cannot be made safe otherwise is closed.
fn make_safe<B: CaptureBackend>(engine: &mut Engine<B>, id: OverlayId) {
    if is_safe(engine, id) {
        return;
    }
    // A panic may come after the change, so what counts is what holds now.
    let _ = catch_unwind(AssertUnwindSafe(|| hide_and_make_solid(engine, id)));
    // The first try to close may get only as far as leaving the source.
    for _ in 0..2 {
        if is_safe(engine, id) {
            return;
        }
        tracing::error!(
            overlay = id.0,
            "emergency recovery closes an overlay it could not hide"
        );
        let _ = catch_unwind(AssertUnwindSafe(|| engine.close_overlay(id)));
    }
}

impl<B: CaptureBackend + 'static> OverlayService for EngineHost<B> {
    fn status(&self) -> CaptureStatus {
        let engine = self.engine();
        CaptureStatus {
            capabilities: engine.capabilities(),
            permission: engine.permission(),
            input_permission: engine.input_permission(),
        }
    }

    fn request_permission(&self) -> PermissionState {
        self.engine().request_permission()
    }

    fn request_input_permission(&self) -> PermissionState {
        self.engine().request_input_permission()
    }

    fn sources(&self) -> Result<SourceList, CommandError> {
        self.engine().list_sources().map_err(engine_error)
    }

    fn overlays(&self) -> Vec<OverlayInfo> {
        self.engine().overlays()
    }

    fn create(&self, request: &CreateOverlay) -> Result<OverlayInfo, CommandError> {
        self.change(|engine| engine.create_overlay(request))
    }

    fn update(&self, id: OverlayId, patch: &OverlayPatch) -> Result<OverlayInfo, CommandError> {
        self.change(|engine| engine.update_overlay(id, patch))
    }

    fn close(&self, id: OverlayId) -> Result<(), CommandError> {
        self.change(|engine| engine.close_overlay(id))
    }

    fn apply_settings(&self, settings: &Settings) {
        self.engine().apply_settings(EngineSettings::from(settings));
    }

    fn set_plan(&self, plan: Capabilities) {
        self.engine().set_plan(plan);
    }

    fn privacy_mode(&self) -> bool {
        self.engine().privacy_mode()
    }

    fn set_privacy_mode(&self, on: bool) -> Result<bool, CommandError> {
        let mut engine = self.engine();
        let result = catch_unwind(AssertUnwindSafe(|| engine.set_privacy_mode(on)));
        if !matches!(result, Ok(false)) {
            (self.notify)(&engine.overlays());
        }
        if let Err(panic) = result {
            resume_unwind(panic);
        }
        if on && !engine.privacy_mode_settled() {
            return Err(CommandError::new(
                ErrorCode::Internal,
                "An overlay marked as sensitive could not be hidden. Close it if nobody should see it.",
            ));
        }
        Ok(engine.privacy_mode())
    }

    fn hold_sources(&self, hold: bool) {
        self.batch(|engine| engine.hold_sources(hold));
    }

    fn bring_on_screen(&self) -> Result<bool, CommandError> {
        self.change(Engine::bring_on_screen)
    }

    fn desktop(&self) -> Result<DesktopLayout, CommandError> {
        self.engine().desktop_layout().map_err(engine_error)
    }

    fn frame_for_new(&self, request: &CreateOverlay) -> Result<Rect, CommandError> {
        self.engine().frame_for_new(request).map_err(engine_error)
    }

    fn emergency(&self) -> Vec<OverlayId> {
        let mut were_visible = Vec::new();
        self.batch(|engine| {
            for overlay in engine.overlays() {
                if overlay.preview {
                    // Not the user's: it must not come back with the others,
                    // and the capture screen makes a new one when it needs it.
                    let _ = catch_unwind(AssertUnwindSafe(|| engine.close_overlay(overlay.id)));
                    continue;
                }
                if overlay.config.visible {
                    were_visible.push(overlay.id);
                }
                make_safe(engine, overlay.id);
            }
        });
        were_visible
    }

    fn set_visible(&self, ids: &[OverlayId], visible: bool) {
        let patch = OverlayPatch {
            visible: Some(visible),
            ..Default::default()
        };
        self.batch(|engine| {
            for id in ids {
                match engine.update_overlay(*id, &patch) {
                    Ok(_) | Err(EngineError::NotFound(_)) => {}
                    Err(error) => {
                        tracing::warn!(overlay = id.0, %error, "could not show or hide an overlay");
                    }
                }
            }
        });
    }

    fn describe_for_saving(&self, ids: &[OverlayId]) -> Result<Vec<OverlayConfig>, CommandError> {
        self.engine().describe_for_saving(ids).map_err(engine_error)
    }

    fn restore(
        &self,
        configs: Vec<OverlayConfig>,
        replace: bool,
    ) -> Result<Vec<Option<OverlayInfo>>, CommandError> {
        self.change(|engine| {
            // The capture screen's preview is not the user's and stays.
            let old: Vec<OverlayId> = engine
                .overlays()
                .iter()
                .filter(|info| replace && !info.preview)
                .map(|info| info.id)
                .collect();
            let results = engine.restore_overlays(configs, &old);
            if !results.is_empty() && results.iter().all(Result::is_err) {
                return results.into_iter().map(|result| result.map(Some)).collect();
            }
            for id in old {
                let _ = engine.close_overlay(id);
            }
            let opened = results.into_iter().map(|result| {
                result
                    .inspect_err(|error| tracing::warn!(%error, "could not open a saved overlay"))
                    .ok()
            });
            Ok(opened.collect())
        })
    }

    fn recovery_candidates(&self, id: OverlayId) -> Result<Vec<SourceCandidate>, CommandError> {
        self.engine().recovery_candidates(id).map_err(engine_error)
    }

    fn reconnect(
        &self,
        id: OverlayId,
        target: Option<CaptureTarget>,
    ) -> Result<OverlayInfo, CommandError> {
        self.change(|engine| match target {
            Some(target) => engine.reconnect_overlay_to(id, target),
            None => engine.reconnect_overlay(id),
        })
    }

    fn shutdown(&self) {
        self.engine().shut_down(INPUT_GRACE);
    }
}

/// Turns an engine failure into what the frontend may see. The messages are
/// fixed texts; the detail of an unexpected failure only goes to the log,
/// and a backend error never contains screen content.
fn engine_error(error: EngineError) -> CommandError {
    match error {
        EngineError::NotFound(_) => {
            CommandError::new(ErrorCode::NotFound, "This overlay no longer exists.")
        }
        EngineError::Invalid(reason) => {
            CommandError::new(ErrorCode::InvalidInput, reason.to_string())
        }
        EngineError::NeedsPro(refusal) => needs_pro(refusal),
        EngineError::Backend(BackendError::Unsupported) => CommandError::new(
            ErrorCode::Unsupported,
            "Screen capture is not available on this system.",
        ),
        EngineError::Backend(BackendError::PermissionDenied) => CommandError::new(
            ErrorCode::PermissionDenied,
            "The app is not allowed to capture the screen.",
        ),
        EngineError::Backend(BackendError::InputPermissionDenied) => CommandError::new(
            ErrorCode::InputPermissionDenied,
            "The app is not allowed to send clicks to other applications.",
        ),
        EngineError::Backend(BackendError::SourceNotFound) => CommandError::new(
            ErrorCode::SourceUnavailable,
            "This window or monitor is no longer available.",
        ),
        EngineError::Backend(BackendError::SourceRefused) => CommandError::new(
            ErrorCode::SourceRefused,
            "The system does not allow this window or monitor to be captured.",
        ),
        EngineError::Backend(error @ (BackendError::DeviceLost | BackendError::Failed(_))) => {
            tracing::error!(%error, "capture engine failure");
            CommandError::new(ErrorCode::Internal, "The overlay could not be updated.")
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Sender, channel};
    use std::time::Duration;

    use ulo_core::engine::fake::{FakeBackend, FakeCall, FakeHandle};
    use ulo_core::engine::{CaptureTarget, ConfigError, OverlayState, SessionEndReason};

    use super::*;

    const WINDOW: CaptureTarget = CaptureTarget::window(101);
    const WAIT: Duration = Duration::from_secs(10);

    /// A host on the fake backend whose notifications arrive on a channel.
    fn host() -> (
        Arc<EngineHost<FakeBackend>>,
        FakeHandle,
        Receiver<Vec<OverlayInfo>>,
    ) {
        let (sender, receiver): (Sender<Vec<OverlayInfo>>, _) = channel();
        let mut handle = None;
        let host = EngineHost::start(
            |events| {
                let backend = FakeBackend::with_sample_sources(events);
                handle = Some(backend.handle());
                backend
            },
            &Settings::default(),
            Box::new(move |overlays| {
                let _ = sender.send(overlays.to_vec());
            }),
        )
        .expect("start host");
        (host, handle.expect("backend was created"), receiver)
    }

    #[test]
    fn every_successful_change_is_announced_with_the_whole_list() {
        let (host, _fake, changes) = host();
        let first = host.create(&CreateOverlay::of(WINDOW)).expect("create");
        assert_eq!(changes.try_recv().expect("announced"), vec![first.clone()]);

        let patch = OverlayPatch {
            visible: Some(false),
            ..Default::default()
        };
        let hidden = host.update(first.id, &patch).expect("update");
        assert_eq!(hidden.state, OverlayState::Hidden);
        assert_eq!(changes.try_recv().expect("announced"), vec![hidden.clone()]);
        assert_eq!(host.overlays(), vec![hidden]);

        host.close(first.id).expect("close");
        assert_eq!(changes.try_recv().expect("announced"), Vec::new());
        assert!(changes.try_recv().is_err(), "nothing is announced twice");
    }

    #[test]
    fn a_failed_change_is_not_announced_and_maps_to_a_stable_code() {
        let (host, fake, changes) = host();
        let cases = [
            (CaptureTarget::window(404), ErrorCode::SourceUnavailable),
            (CaptureTarget::window(102), ErrorCode::SourceRefused),
        ];
        fake.refuse(CaptureTarget::window(102));
        for (target, code) in cases {
            let error = host.create(&CreateOverlay::of(target)).expect_err("fails");
            assert_eq!(error.code, code);
        }
        let error = host.close(OverlayId(7)).expect_err("unknown overlay");
        assert_eq!(error.code, ErrorCode::NotFound);
        assert!(changes.try_recv().is_err());
        assert!(host.overlays().is_empty());
    }

    #[test]
    fn a_change_that_fails_half_way_and_costs_the_source_is_still_announced() {
        let (host, fake, changes) = host();
        let overlay = host.create(&CreateOverlay::of(WINDOW)).expect("create");
        changes.try_recv().expect("creation announced");

        // Neither the new session nor the old one takes the overlay.
        fake.fail_next(FakeCall::Connect, BackendError::Failed("new".into()));
        fake.fail_next(FakeCall::Connect, BackendError::Failed("old".into()));
        let patch = OverlayPatch {
            target: Some(CaptureTarget::monitor(1)),
            ..Default::default()
        };
        let error = host.update(overlay.id, &patch).expect_err("the move fails");
        assert_eq!(error.code, ErrorCode::Internal);

        let announced = changes.try_recv().expect("the loss is announced");
        assert_eq!(announced[0].state, OverlayState::SourceLost);
        assert_eq!(announced, host.overlays());
    }

    #[test]
    fn what_the_backend_reports_reaches_the_frontend_without_a_command() {
        let (host, fake, changes) = host();
        let overlay = host.create(&CreateOverlay::of(WINDOW)).expect("create");
        changes.try_recv().expect("creation announced");

        let session = fake.session_for(WINDOW).expect("session").id;
        fake.end_session(session, SessionEndReason::SourceClosed);
        let announced = changes.recv_timeout(WAIT).expect("loss announced");
        assert_eq!(announced.len(), 1);
        assert_eq!(announced[0].id, overlay.id);
        assert_eq!(announced[0].state, OverlayState::SourceLost);
        assert_eq!(
            announced[0].lost_reason,
            Some(SessionEndReason::SourceClosed)
        );

        // An event that changes nothing is not announced.
        fake.end_session(session, SessionEndReason::SourceClosed);
        assert!(changes.recv_timeout(Duration::from_millis(100)).is_err());
    }

    #[test]
    fn an_event_that_goes_wrong_does_not_end_the_thread() {
        let mut handle = None;
        let (sender, announced) = channel();
        let broken = std::sync::atomic::AtomicBool::new(true);
        let live = |overlay: &OverlayInfo| overlay.state == OverlayState::Live;
        let host = EngineHost::start(
            |events| {
                let backend = FakeBackend::with_sample_sources(events);
                handle = Some(backend.handle());
                backend
            },
            &Settings::default(),
            Box::new(move |overlays| {
                let all_live = overlays.iter().all(live);
                if !all_live && broken.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    panic!("the announcement goes wrong");
                }
                let _ = sender.send(all_live);
            }),
        )
        .expect("start host");
        let fake = handle.expect("backend was created");
        for target in [WINDOW, CaptureTarget::monitor(1)] {
            host.create(&CreateOverlay::of(target)).expect("create");
            assert_eq!(announced.recv_timeout(WAIT), Ok(true));
        }
        let session = fake.session_for(WINDOW).expect("session").id;
        fake.end_session(session, SessionEndReason::Failed);
        // The loss is still announced, and the overlay gets its source back
        // by itself.
        assert_eq!(announced.recv_timeout(WAIT), Ok(false));
        assert_eq!(announced.recv_timeout(WAIT), Ok(true));
        assert!(host.overlays().iter().all(live));
    }

    #[test]
    fn changed_settings_reach_running_sessions() {
        let (host, fake, _changes) = host();
        host.create(&CreateOverlay::of(WINDOW)).expect("create");
        let settings = Settings {
            adaptive_refresh: false,
            resolution_scale_percent: 50,
            ..Settings::default()
        };
        host.apply_settings(&settings);
        let tuning = fake.session_for(WINDOW).expect("session").tuning;
        assert!(!tuning.adaptive);
        assert_eq!(tuning.resolution_scale_percent, 50);
    }

    #[test]
    fn status_and_sources_come_from_the_backend() {
        let (host, fake, _changes) = host();
        let status = host.status();
        assert!(status.capabilities.capture_supported);
        assert_eq!(status.permission, PermissionState::Granted);
        assert_eq!(host.sources().expect("sources").windows.len(), 3);

        fake.set_permission(PermissionState::Denied);
        assert_eq!(host.status().permission, PermissionState::Denied);
        assert_eq!(host.request_permission(), PermissionState::Denied);
        assert_eq!(
            host.sources().expect_err("denied").code,
            ErrorCode::PermissionDenied
        );
    }

    #[test]
    fn a_restore_that_opens_nothing_leaves_the_open_overlays_alone() {
        let (host, fake, changes) = host();
        let old = host.create(&CreateOverlay::of(WINDOW)).expect("create");
        changes.try_recv().expect("creation announced");
        let saved = host.describe_for_saving(&[old.id]).expect("describe");

        fake.fail_next(FakeCall::CreateSurface, BackendError::DeviceLost);
        let error = host.restore(saved.clone(), true).expect_err("fails");
        assert_eq!(error.code, ErrorCode::Internal);
        assert_eq!(host.overlays(), vec![old.clone()]);
        assert!(changes.try_recv().is_err());

        // One that opens is enough to take the place of the old ones.
        fake.fail_next(FakeCall::CreateSurface, BackendError::DeviceLost);
        let two = vec![saved[0].clone(), saved[0].clone()];
        let opened = host.restore(two, true).expect("restore");
        assert!(opened[0].is_none());
        let now = host.overlays();
        assert_eq!(opened[1].as_ref(), Some(&now[0]));
        assert_eq!(now.len(), 1);
        assert_ne!(now[0].id, old.id);
        assert_eq!(changes.try_recv().expect("announced once"), now);
        assert!(changes.try_recv().is_err());
    }

    #[test]
    fn dropping_the_host_closes_every_overlay_and_ends_the_event_thread() {
        let (host, fake, _changes) = host();
        host.create(&CreateOverlay::of(WINDOW)).expect("create");
        drop(host);
        let stats = fake.stats();
        assert_eq!((stats.live_sessions, stats.live_surfaces), (0, 0));
    }

    #[test]
    fn errors_shown_to_the_user_carry_no_detail_of_the_failure() {
        let invalid = engine_error(EngineError::Invalid(ConfigError::NameEmpty));
        assert_eq!(invalid.code, ErrorCode::InvalidInput);
        assert_eq!(invalid.message, "The name must not be empty.");

        let internal = engine_error(BackendError::Failed("HRESULT 0x887A0005".into()).into());
        assert_eq!(internal.code, ErrorCode::Internal);
        assert!(!internal.message.contains("HRESULT"));

        assert_eq!(
            engine_error(BackendError::Unsupported.into()).code,
            ErrorCode::Unsupported
        );
        assert_eq!(
            engine_error(BackendError::DeviceLost.into()).code,
            ErrorCode::Internal
        );
    }

    #[test]
    fn an_unexpected_backend_failure_is_reported_as_internal() {
        let (host, fake, changes) = host();
        fake.fail_next(FakeCall::CreateSurface, BackendError::Failed("boom".into()));
        let error = host.create(&CreateOverlay::of(WINDOW)).expect_err("fails");
        assert_eq!(error.code, ErrorCode::Internal);
        assert!(changes.try_recv().is_err());
    }
}
