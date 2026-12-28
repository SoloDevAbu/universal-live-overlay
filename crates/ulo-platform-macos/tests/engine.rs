//! The capture engine on the real macOS backend: overlays created, changed
//! and closed through `ulo_core::engine::Engine`, on a real GPU and window
//! server.
//!
//! As in the application, the engine is called from worker threads while
//! the main thread serves AppKit. Most tests feed the backend generated
//! frames, which need no permission and change with every frame; real
//! ScreenCaptureKit capture is tested where the machine already permits it.
//! AppKit needs the main thread, so this file is its own small harness.

#[cfg(target_os = "macos")]
mod helper;

fn main() {
    #[cfg(target_os = "macos")]
    macos::run();
}

#[cfg(target_os = "macos")]
mod macos {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::sync::mpsc::{self, Receiver};
    use std::time::{Duration, Instant};

    use objc2::MainThreadOnly;
    use objc2::rc::Retained;
    use objc2_app_kit::{
        NSApplication, NSApplicationDidChangeScreenParametersNotification, NSBackingStoreType,
        NSColor, NSWindow, NSWindowStyleMask,
    };
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_foundation::{NSNotificationCenter, NSString};
    use ulo_core::controls::{ControlLayout, OverlayControl};
    use ulo_core::engine::{
        BackendError, BackendEvent, CaptureTarget, Color, CreateOverlay, Engine, EngineError,
        EngineSettings, EventSink, OverlayId, OverlayPatch, OverlayState, OverlayStyle,
        PermissionState, SessionEndReason,
    };
    use ulo_core::forward::{InputRefusal, PointerButton, PointerInput, SourceInput};
    use ulo_core::{Point, Rect, RefreshRate, Size};
    use ulo_platform_macos::{
        BackendDiagnostics, DragKeys, MacBackend, MacBackendOptions, MainThreadMarker,
        PointerAction, SurfaceProbe, capture, standalone,
    };

    use crate::helper::{self, Got, HELPER_VARIABLE, Helper};

    /// `Err` carries the reason a test could not run on this machine.
    type Outcome = Result<(), String>;
    type Test = fn(MainThreadMarker) -> Outcome;

    const TESTS: &[(&str, Test)] = &[
        (
            "overlays_of_one_source_share_one_session",
            overlays_of_one_source_share_one_session,
        ),
        (
            "each_overlay_is_paced_to_its_own_rate",
            each_overlay_is_paced_to_its_own_rate,
        ),
        (
            "a_frozen_overlay_draws_nothing_and_resumes",
            a_frozen_overlay_draws_nothing_and_resumes,
        ),
        (
            "a_hidden_overlay_draws_nothing_and_resumes",
            a_hidden_overlay_draws_nothing_and_resumes,
        ),
        (
            "an_overlay_can_be_moved_resized_and_cropped",
            an_overlay_can_be_moved_resized_and_cropped,
        ),
        (
            "window_attributes_are_set_and_read_back",
            window_attributes_are_set_and_read_back,
        ),
        (
            "a_reused_window_has_nothing_of_the_overlay_before_it",
            a_reused_window_has_nothing_of_the_overlay_before_it,
        ),
        (
            "a_frozen_overlay_is_drawn_again_when_its_look_changes",
            a_frozen_overlay_is_drawn_again_when_its_look_changes,
        ),
        (
            "privacy_mode_takes_sensitive_overlays_off_the_screen",
            privacy_mode_takes_sensitive_overlays_off_the_screen,
        ),
        (
            "the_user_moves_an_overlay_and_the_engine_learns_where_it_went",
            the_user_moves_an_overlay_and_the_engine_learns_where_it_went,
        ),
        (
            "an_edge_resizes_and_a_locked_overlay_keeps_its_proportions",
            an_edge_resizes_and_a_locked_overlay_keeps_its_proportions,
        ),
        (
            "a_dragged_overlay_snaps_to_other_overlays",
            a_dragged_overlay_snaps_to_other_overlays,
        ),
        (
            "the_controls_show_under_the_pointer_and_do_what_they_stand_for",
            the_controls_show_under_the_pointer_and_do_what_they_stand_for,
        ),
        (
            "an_overlay_the_mouse_passes_through_shows_no_controls",
            an_overlay_the_mouse_passes_through_shows_no_controls,
        ),
        (
            "an_interactive_overlay_gives_the_pointer_to_its_source",
            an_interactive_overlay_gives_the_pointer_to_its_source,
        ),
        (
            "what_is_the_overlays_own_stays_with_an_interactive_overlay",
            what_is_the_overlays_own_stays_with_an_interactive_overlay,
        ),
        (
            "no_button_stays_down_when_interactive_mode_ends",
            no_button_stays_down_when_interactive_mode_ends,
        ),
        (
            "closed_windows_are_reused_up_to_the_pool_size",
            closed_windows_are_reused_up_to_the_pool_size,
        ),
        (
            "churn_through_the_pool_destroys_no_window",
            churn_through_the_pool_destroys_no_window,
        ),
        (
            "a_source_that_does_not_exist_leaves_nothing_behind",
            a_source_that_does_not_exist_leaves_nothing_behind,
        ),
        (
            "sources_are_listed_without_the_apps_own_windows",
            sources_are_listed_without_the_apps_own_windows,
        ),
        (
            "a_display_is_captured_and_shared",
            a_display_is_captured_and_shared,
        ),
        (
            "a_window_is_captured_resized_and_lost",
            a_window_is_captured_resized_and_lost,
        ),
        (
            "another_application_gets_the_clicks_on_an_overlay",
            another_application_gets_the_clicks_on_an_overlay,
        ),
        (
            "changed_displays_are_reported_and_move_no_overlay",
            changed_displays_are_reported_and_move_no_overlay,
        ),
        (
            "a_saved_overlay_of_a_display_opens_on_it_or_waits_out_of_sight",
            a_saved_overlay_of_a_display_opens_on_it_or_waits_out_of_sight,
        ),
        (
            "an_overlay_takes_the_window_picked_for_it",
            an_overlay_takes_the_window_picked_for_it,
        ),
    ];

    pub fn run() {
        if std::env::var_os(HELPER_VARIABLE).is_some() {
            helper::run();
        }
        let mtm = standalone::init().expect("the test binary starts on the main thread");
        println!(
            "Screen Recording permission: {}",
            if capture::has_permission() {
                "granted"
            } else {
                "not granted"
            }
        );
        let filter = std::env::args().nth(1).filter(|arg| !arg.starts_with('-'));
        let (mut passed, mut skipped, mut failed) = (0, 0, 0);
        for (name, test) in TESTS {
            if filter.as_ref().is_some_and(|f| !name.contains(f.as_str())) {
                continue;
            }
            let result =
                standalone::with_autorelease_pool(|| catch_unwind(AssertUnwindSafe(|| test(mtm))));
            // Windows closed by a test leave the screen before the next one.
            standalone::pump(mtm, Duration::from_millis(50));
            match result {
                Ok(Ok(())) => {
                    passed += 1;
                    println!("test {name} ... ok");
                }
                Ok(Err(reason)) => {
                    skipped += 1;
                    println!("test {name} ... SKIPPED ({reason})");
                }
                Err(_) => {
                    failed += 1;
                    println!("test {name} ... FAILED");
                }
            }
        }
        println!("\n{passed} passed, {failed} failed, {skipped} skipped");
        if failed > 0 {
            std::process::exit(1);
        }
    }

    /// The left button, pressed once and let go.
    const DOWN: PointerAction = PointerAction::Down {
        button: PointerButton::Left,
        clicks: 1,
    };
    const UP: PointerAction = PointerAction::Up {
        button: PointerButton::Left,
    };

    const SETTINGS: EngineSettings = EngineSettings {
        default_refresh_rate: RefreshRate::Fps30,
        default_opacity_percent: 100,
        adaptive_refresh: true,
        resolution_scale_percent: 100,
        exclude_overlays_from_capture: false,
        snap_distance: Some(12),
    };

    /// An engine on the macOS backend, with the backend's events at hand.
    struct Rig {
        mtm: MainThreadMarker,
        engine: Engine<MacBackend>,
        events: Receiver<BackendEvent>,
    }

    impl Rig {
        fn new(mtm: MainThreadMarker, options: MacBackendOptions) -> Self {
            let (sender, events) = mpsc::channel();
            let sink = EventSink::new(move |event| {
                let _ = sender.send(event);
            });
            Self {
                mtm,
                engine: Engine::new(MacBackend::with_options(sink, options), SETTINGS),
                events,
            }
        }

        /// A backend fed with generated frames.
        fn synthetic(mtm: MainThreadMarker) -> Self {
            Self::new(
                mtm,
                MacBackendOptions {
                    synthetic_frames: Some(Size::new(640, 360)),
                    ..MacBackendOptions::default()
                },
            )
        }

        /// Calls the engine the way the application does: from a worker
        /// thread, while the main thread keeps serving AppKit.
        fn call<R: Send>(&mut self, work: impl FnOnce(&mut Engine<MacBackend>) -> R + Send) -> R {
            let (mtm, engine) = (self.mtm, &mut self.engine);
            std::thread::scope(|scope| {
                let worker = scope.spawn(move || work(engine));
                while !worker.is_finished() {
                    standalone::pump(mtm, Duration::from_millis(2));
                }
                match worker.join() {
                    Ok(result) => result,
                    Err(panic) => std::panic::resume_unwind(panic),
                }
            })
        }

        fn monitor(&mut self) -> CaptureTarget {
            let sources = self
                .call(|engine| engine.list_sources())
                .expect("list sources");
            let monitor = sources
                .monitors
                .iter()
                .find(|monitor| monitor.primary)
                .expect("a primary monitor");
            CaptureTarget::monitor(monitor.id)
        }

        fn create(&mut self, request: CreateOverlay) -> OverlayId {
            self.call(|engine| engine.create_overlay(&request))
                .expect("create overlay")
                .id
        }

        fn update(&mut self, id: OverlayId, patch: OverlayPatch) {
            self.call(|engine| engine.update_overlay(id, &patch))
                .expect("update overlay");
        }

        fn close(&mut self, id: OverlayId) {
            self.call(|engine| engine.close_overlay(id))
                .expect("close overlay");
        }

        fn diagnostics(&self) -> BackendDiagnostics {
            self.engine.backend().diagnostics()
        }

        /// Frames the GPU has finished for an overlay.
        fn presented(&self, id: OverlayId) -> u64 {
            self.stats(id).presented
        }

        fn stats(&self, id: OverlayId) -> ulo_platform_macos::StatsSnapshot {
            self.engine
                .backend()
                .surface_stats()
                .iter()
                .find(|(overlay, _)| *overlay == id)
                .map(|(_, stats)| stats.snapshot())
                .expect("the overlay has statistics")
        }

        fn reset_stats(&self) {
            for (_, stats) in self.engine.backend().surface_stats() {
                stats.reset();
            }
        }

        fn pump(&self, duration: Duration) {
            standalone::pump(self.mtm, duration);
        }

        /// The overlay's window as the system has it.
        fn probe(&self, id: OverlayId) -> SurfaceProbe {
            self.engine
                .backend()
                .probe(id)
                .expect("the overlay has a window")
        }

        /// What the user's pointer would do at a desktop pixel.
        fn pointer(&self, id: OverlayId, action: PointerAction, at: (i32, i32)) {
            self.pointer_with(id, action, at, DragKeys::default());
        }

        fn pointer_with(
            &self,
            id: OverlayId,
            action: PointerAction,
            at: (i32, i32),
            keys: DragKeys,
        ) {
            let at = Point { x: at.0, y: at.1 };
            assert!(
                self.engine.backend().pointer(id, action, at, keys),
                "the overlay has a window"
            );
        }

        /// Presses and lets go at one place.
        fn click(&self, id: OverlayId, at: (i32, i32)) {
            self.pointer(id, DOWN, at);
            self.pointer(id, UP, at);
        }

        fn recorded_frame(&self, id: OverlayId) -> Rect {
            self.engine.overlay(id).expect("overlay").config.frame
        }

        /// Serves AppKit until `done` holds. Returns whether it did in time.
        fn wait_until(&self, timeout: Duration, mut done: impl FnMut(&Self) -> bool) -> bool {
            let deadline = Instant::now() + timeout;
            loop {
                if done(self) {
                    return true;
                }
                if Instant::now() >= deadline {
                    return false;
                }
                self.pump(Duration::from_millis(20));
            }
        }

        /// Hands the backend's events to the engine, as the application's
        /// event thread does, and returns them.
        fn deliver_events(&mut self) -> Vec<BackendEvent> {
            let events: Vec<BackendEvent> = self.events.try_iter().collect();
            for event in &events {
                self.engine.handle_event(*event);
            }
            events
        }

        fn close_all(&mut self) {
            self.call(|engine| engine.close_all());
        }
    }

    /// Where the `index`-th test overlay goes: a row of small windows.
    fn frame(index: u32) -> Rect {
        Rect::new(
            40 + (index as i32 % 4) * 340,
            80 + (index as i32 / 4) * 200,
            320,
            180,
        )
    }

    fn request(target: CaptureTarget, index: u32, rate: RefreshRate) -> CreateOverlay {
        CreateOverlay {
            frame: Some(frame(index)),
            refresh_rate: Some(rate),
            ..CreateOverlay::of(target)
        }
    }

    fn overlays_of_one_source_share_one_session(mtm: MainThreadMarker) -> Outcome {
        let mut rig = Rig::synthetic(mtm);
        let monitor = rig.monitor();
        assert!(!rig.diagnostics().live_activity, "nothing is live yet");

        let ids: Vec<OverlayId> = (0..3)
            .map(|index| rig.create(request(monitor, index, RefreshRate::Fps30)))
            .collect();
        assert_eq!(rig.engine.stats().overlays, 3);
        assert_eq!(rig.engine.stats().sessions, 1, "one capture for one source");
        assert_eq!(rig.diagnostics().sessions, 1);
        assert_eq!(rig.diagnostics().panels_created, 3);
        assert!(rig.diagnostics().live_activity);

        let all_show = rig.wait_until(Duration::from_secs(5), |rig| {
            ids.iter().all(|id| rig.presented(*id) >= 10)
        });
        assert!(all_show, "every overlay shows the shared source");
        for id in &ids {
            assert_eq!(rig.stats(*id).failed, 0);
        }

        // Closing one leaves the capture running for the others.
        rig.close(ids[0]);
        assert_eq!(rig.diagnostics().sessions, 1);
        let before = rig.presented(ids[1]);
        assert!(
            rig.wait_until(Duration::from_secs(3), |rig| rig.presented(ids[1])
                > before + 5)
        );

        rig.close_all();
        assert_eq!(rig.engine.stats().sessions, 0);
        let diagnostics = rig.diagnostics();
        assert_eq!(
            diagnostics.sessions, 0,
            "the capture stopped with its last overlay"
        );
        assert!(
            !diagnostics.live_activity,
            "an app without overlays is idle"
        );
        assert_eq!(diagnostics.panels_pooled, 3);
        assert_eq!(diagnostics.panels_destroyed, 0);
        assert!(rig.engine.backend().surface_stats().is_empty());
        Ok(())
    }

    fn each_overlay_is_paced_to_its_own_rate(mtm: MainThreadMarker) -> Outcome {
        let mut rig = Rig::synthetic(mtm);
        let monitor = rig.monitor();
        let fast = rig.create(request(monitor, 0, RefreshRate::Fps60));
        let slow = rig.create(request(monitor, 1, RefreshRate::Fps15));
        assert_eq!(rig.engine.stats().sessions, 1);
        rig.pump(Duration::from_millis(500));
        rig.reset_stats();
        let started = Instant::now();
        rig.pump(Duration::from_secs(2));
        let seconds = started.elapsed().as_secs_f64();
        let (fast, slow) = (rig.stats(fast), rig.stats(slow));
        println!(
            "    in {seconds:.2} s: {} frames at 60 FPS, {} frames at 15 FPS",
            fast.presented, slow.presented
        );
        // A hosted machine stalls now and then, so the lower bounds are
        // loose. The upper bound is what pacing guarantees and is strict.
        let slow_limit = (15.0 * seconds).ceil() as u64 + 2;
        assert!(
            slow.received <= slow_limit,
            "the 15 FPS overlay was given {} frames, more than its rate allows ({slow_limit})",
            slow.received
        );
        assert!(slow.presented >= 10, "the slow overlay still runs");
        assert!(
            fast.presented > slow.presented * 2,
            "the fast overlay is not held back by the slow one"
        );
        rig.close_all();
        Ok(())
    }

    fn a_frozen_overlay_draws_nothing_and_resumes(mtm: MainThreadMarker) -> Outcome {
        pauses_and_resumes(
            mtm,
            OverlayPatch {
                frozen: Some(true),
                ..OverlayPatch::default()
            },
            OverlayPatch {
                frozen: Some(false),
                ..OverlayPatch::default()
            },
            OverlayState::Frozen,
        )
    }

    fn a_hidden_overlay_draws_nothing_and_resumes(mtm: MainThreadMarker) -> Outcome {
        pauses_and_resumes(
            mtm,
            OverlayPatch {
                visible: Some(false),
                ..OverlayPatch::default()
            },
            OverlayPatch {
                visible: Some(true),
                ..OverlayPatch::default()
            },
            OverlayState::Hidden,
        )
    }

    fn pauses_and_resumes(
        mtm: MainThreadMarker,
        pause: OverlayPatch,
        resume: OverlayPatch,
        paused_state: OverlayState,
    ) -> Outcome {
        let mut rig = Rig::synthetic(mtm);
        let monitor = rig.monitor();
        let id = rig.create(request(monitor, 0, RefreshRate::Fps30));
        assert!(rig.wait_until(Duration::from_secs(5), |rig| rig.presented(id) >= 5));

        rig.update(id, pause);
        assert_eq!(rig.engine.overlay(id).expect("overlay").state, paused_state);
        // Frames already on their way may still land.
        rig.pump(Duration::from_millis(200));
        rig.reset_stats();
        rig.pump(Duration::from_millis(700));
        let paused = rig.stats(id);
        assert_eq!(paused.received, 0, "nothing is drawn for a paused overlay");
        let diagnostics = rig.diagnostics();
        assert_eq!(
            diagnostics.sessions, 1,
            "the capture is kept, not restarted"
        );
        assert!(
            !diagnostics.live_activity,
            "a capture nobody watches asks nothing of the system"
        );

        rig.update(id, resume);
        assert_eq!(
            rig.engine.overlay(id).expect("overlay").state,
            OverlayState::Live
        );
        assert!(
            rig.wait_until(Duration::from_secs(5), |rig| rig.presented(id) >= 5),
            "frames return with the demand"
        );
        assert!(rig.diagnostics().live_activity);
        rig.close_all();
        Ok(())
    }

    fn an_overlay_can_be_moved_resized_and_cropped(mtm: MainThreadMarker) -> Outcome {
        let mut rig = Rig::synthetic(mtm);
        let monitor = rig.monitor();
        let id = rig.create(request(monitor, 0, RefreshRate::Fps30));
        assert!(rig.wait_until(Duration::from_secs(5), |rig| rig.presented(id) >= 3));
        let patch = OverlayPatch {
            frame: Some(Rect::new(120, 160, 400, 300)),
            crop: Some(Some(Rect::new(100, 50, 200, 150))),
            opacity_percent: Some(60),
            click_through: Some(true),
            always_on_top: Some(false),
            exclude_from_capture: Some(true),
            refresh_rate: Some(RefreshRate::Fps60),
            ..OverlayPatch::default()
        };
        rig.update(id, patch);
        let info = rig.engine.overlay(id).expect("overlay");
        assert_eq!(info.config.frame, Rect::new(120, 160, 400, 300));
        assert_eq!(info.config.crop, Some(Rect::new(100, 50, 200, 150)));
        rig.reset_stats();
        assert!(
            rig.wait_until(Duration::from_secs(5), |rig| rig.presented(id) >= 5),
            "the overlay keeps drawing at its new size"
        );
        assert_eq!(rig.stats(id).failed, 0);
        // The same description again changes nothing and costs nothing.
        rig.update(id, OverlayPatch::default());
        rig.close_all();
        assert_eq!(rig.diagnostics().panels_destroyed, 0);
        Ok(())
    }

    fn closed_windows_are_reused_up_to_the_pool_size(mtm: MainThreadMarker) -> Outcome {
        let mut rig = Rig::new(
            mtm,
            MacBackendOptions {
                synthetic_frames: Some(Size::new(320, 180)),
                pool_capacity: 2,
                ..MacBackendOptions::default()
            },
        );
        let monitor = rig.monitor();
        let ids: Vec<OverlayId> = (0..3)
            .map(|index| rig.create(request(monitor, index, RefreshRate::Fps30)))
            .collect();
        assert!(rig.wait_until(Duration::from_secs(5), |rig| {
            ids.iter().all(|id| rig.presented(*id) >= 2)
        }));
        rig.close_all();
        rig.pump(Duration::from_millis(100));
        let closed = rig.diagnostics();
        assert_eq!(closed.panels_created, 3);
        assert_eq!(
            closed.panels_pooled, 2,
            "the pool keeps what it has room for"
        );
        assert_eq!(closed.panels_destroyed, 1, "and only the rest is destroyed");

        // New overlays, of another size, take the pooled windows.
        let again: Vec<OverlayId> = (0..2)
            .map(|index| {
                rig.create(CreateOverlay {
                    frame: Some(Rect::new(60 + index * 500, 300, 480, 270)),
                    ..CreateOverlay::of(monitor)
                })
            })
            .collect();
        let reused = rig.diagnostics();
        assert_eq!(reused.panels_created, 3, "no new window was needed");
        assert_eq!(reused.panels_reused, 2);
        assert_eq!(reused.panels_pooled, 0);
        for id in &again {
            // A window from the pool starts empty and counts from zero.
            assert!(
                rig.wait_until(Duration::from_secs(5), |rig| rig.presented(*id) >= 3),
                "a reused window shows its new source"
            );
            assert_eq!(rig.stats(*id).failed, 0);
        }
        rig.close_all();
        Ok(())
    }

    fn churn_through_the_pool_destroys_no_window(mtm: MainThreadMarker) -> Outcome {
        let mut rig = Rig::synthetic(mtm);
        let monitor = rig.monitor();
        for round in 0..40u32 {
            // Sizes alternate, as they do when overlays come and go.
            let size = if round.is_multiple_of(2) {
                (320, 180)
            } else {
                (480, 270)
            };
            let id = rig.create(CreateOverlay {
                frame: Some(Rect::new(40, 80, size.0, size.1)),
                refresh_rate: Some(RefreshRate::Fps60),
                ..CreateOverlay::of(monitor)
            });
            assert!(
                rig.wait_until(Duration::from_secs(5), |rig| rig.presented(id) >= 1),
                "round {round}: the overlay showed a frame"
            );
            rig.close(id);
            assert_eq!(rig.diagnostics().sessions, 0);
        }
        let diagnostics = rig.diagnostics();
        assert_eq!(
            diagnostics.panels_created, 1,
            "one window served every overlay"
        );
        assert_eq!(diagnostics.panels_reused, 39);
        assert_eq!(diagnostics.panels_destroyed, 0);
        assert!(!diagnostics.live_activity);
        Ok(())
    }

    fn a_source_that_does_not_exist_leaves_nothing_behind(mtm: MainThreadMarker) -> Outcome {
        let mut rig = Rig::synthetic(mtm);
        for target in [
            CaptureTarget::monitor(0xdead_beef),
            CaptureTarget::monitor(u64::MAX),
            CaptureTarget::window(12_345_678),
        ] {
            let request = CreateOverlay::of(target);
            let error = rig
                .call(|engine| engine.create_overlay(&request))
                .expect_err("no such source");
            assert_eq!(error, EngineError::Backend(BackendError::SourceNotFound));
        }
        let diagnostics = rig.diagnostics();
        assert_eq!(rig.engine.stats().overlays, 0);
        assert_eq!(diagnostics.sessions, 0);
        assert_eq!(diagnostics.panels_created, 0);
        assert!(!diagnostics.live_activity);
        Ok(())
    }

    fn test_window(mtm: MainThreadMarker, title: &str) -> Retained<NSWindow> {
        let rect = CGRect::new(CGPoint::new(200.0, 200.0), CGSize::new(400.0, 300.0));
        // SAFETY: created on the main thread, and kept by the caller.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                NSWindow::alloc(mtm),
                rect,
                NSWindowStyleMask::Titled | NSWindowStyleMask::Resizable,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: the test owns the window; AppKit must not release it too.
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(&NSString::from_str(title));
        window.setBackgroundColor(Some(&NSColor::systemOrangeColor()));
        window.orderFrontRegardless();
        window
    }

    fn sources_are_listed_without_the_apps_own_windows(mtm: MainThreadMarker) -> Outcome {
        if !capture::has_permission() {
            return Err("Screen Recording permission is not granted".to_owned());
        }
        let window = test_window(mtm, "ULO own window");
        let id = window.windowNumber() as u64;
        standalone::pump(mtm, Duration::from_millis(500));

        let mut rig = Rig::new(mtm, MacBackendOptions::default());
        let sources = rig
            .call(|engine| engine.list_sources())
            .expect("list sources");
        assert!(!sources.monitors.is_empty());
        assert_eq!(sources.monitors.iter().filter(|m| m.primary).count(), 1);
        for monitor in &sources.monitors {
            assert!(!monitor.bounds.is_empty());
            assert!(!monitor.name.is_empty());
            assert!(monitor.scale_percent >= 100);
        }
        let primary = sources
            .monitors
            .iter()
            .find(|m| m.primary)
            .expect("primary");
        assert_eq!((primary.bounds.x, primary.bounds.y), (0, 0));
        println!(
            "    {} monitor(s), primary {}x{} at {} %, {} window(s) listed",
            sources.monitors.len(),
            primary.bounds.width,
            primary.bounds.height,
            primary.scale_percent,
            sources.windows.len()
        );
        assert!(
            sources.windows.iter().all(|listed| listed.id != id),
            "the app's own window is not offered as a source"
        );
        // And it cannot be captured by naming it either.
        let request = CreateOverlay::of(CaptureTarget::window(id));
        let error = rig
            .call(|engine| engine.create_overlay(&request))
            .expect_err("own window");
        assert_eq!(error, EngineError::Backend(BackendError::SourceNotFound));
        assert_eq!(rig.diagnostics().sessions, 0);
        window.close();
        Ok(())
    }

    fn a_display_is_captured_and_shared(mtm: MainThreadMarker) -> Outcome {
        if !capture::has_permission() {
            return Err("Screen Recording permission is not granted".to_owned());
        }
        let mut rig = Rig::new(mtm, MacBackendOptions::default());
        let sources = rig
            .call(|engine| engine.list_sources())
            .expect("list sources");
        let monitor = sources
            .monitors
            .iter()
            .find(|m| m.primary)
            .expect("primary");
        let target = CaptureTarget::monitor(monitor.id);

        let first = rig.create(request(target, 0, RefreshRate::Fps30));
        let info = rig.engine.overlay(first).expect("overlay");
        assert_eq!(info.state, OverlayState::Live);
        assert_eq!(
            info.source_size,
            Some(monitor.bounds.size()),
            "the capture reports the monitor's own pixel size"
        );
        assert!(
            rig.wait_until(Duration::from_secs(10), |rig| rig.presented(first) >= 1),
            "the first frame of the display reaches the overlay"
        );

        // The screen of a build machine barely changes. A second overlay
        // must still get a picture at once: the newest frame of the shared
        // capture, not whatever comes next.
        let second = rig.create(request(target, 1, RefreshRate::Fps30));
        assert_eq!(rig.engine.stats().sessions, 1);
        assert_eq!(rig.diagnostics().sessions, 1);
        assert!(
            rig.wait_until(Duration::from_secs(2), |rig| rig.presented(second) >= 1),
            "an overlay joining a still source is not left empty"
        );

        // A crop of a still source shows without waiting for a new frame.
        let before = rig.presented(second);
        rig.update(
            second,
            OverlayPatch {
                crop: Some(Some(Rect::new(0, 0, 200, 100))),
                ..OverlayPatch::default()
            },
        );
        assert!(
            rig.wait_until(Duration::from_secs(2), |rig| rig.presented(second) > before),
            "a changed crop is drawn at once"
        );

        rig.pump(Duration::from_secs(1));
        let events = rig.deliver_events();
        assert!(
            events.is_empty(),
            "a steady display reports nothing: {events:?}"
        );
        println!(
            "    display capture: {} and {} frames shown",
            rig.presented(first),
            rig.presented(second)
        );
        rig.close_all();
        assert_eq!(rig.diagnostics().sessions, 0);
        assert!(!rig.diagnostics().live_activity);
        Ok(())
    }

    fn a_window_is_captured_resized_and_lost(mtm: MainThreadMarker) -> Outcome {
        if !capture::has_permission() {
            return Err("Screen Recording permission is not granted".to_owned());
        }
        let window = test_window(mtm, "ULO test source");
        let id = window.windowNumber() as u64;
        standalone::pump(mtm, Duration::from_millis(500));

        // Only a test captures a window of its own process.
        let mut rig = Rig::new(
            mtm,
            MacBackendOptions {
                capture_own_windows: true,
                ..MacBackendOptions::default()
            },
        );
        let sources = rig
            .call(|engine| engine.list_sources())
            .expect("list sources");
        let listed = sources
            .windows
            .iter()
            .find(|listed| listed.id == id)
            .expect("the window is listed");
        assert_eq!(listed.title.reveal(), "ULO test source");
        assert!(!listed.minimized);
        assert!(!listed.bounds.is_empty());
        let size = listed.bounds.size();

        let overlay = rig.create(request(CaptureTarget::window(id), 0, RefreshRate::Fps30));
        let info = rig.engine.overlay(overlay).expect("overlay");
        assert_eq!(info.source_size, Some(size));
        assert_eq!(info.config.source.label.reveal(), "ULO test source");
        assert!(
            rig.wait_until(Duration::from_secs(10), |rig| rig.presented(overlay) >= 1),
            "the window's picture reaches the overlay"
        );

        // Resizing the source is reported with its new size.
        window.setFrame_display(
            CGRect::new(CGPoint::new(200.0, 200.0), CGSize::new(520.0, 360.0)),
            true,
        );
        let mut resized = None;
        rig.wait_until(Duration::from_secs(10), |rig| {
            resized = rig.events.try_iter().find_map(|event| match event {
                BackendEvent::SourceResized { size, .. } => Some((event, size)),
                _ => None,
            });
            resized.is_some()
        });
        let (event, new_size) = resized.expect("the resize is reported");
        println!(
            "    window resized from {}x{} to {}x{}",
            size.width, size.height, new_size.width, new_size.height
        );
        assert!(new_size.width > size.width && new_size.height > size.height);
        assert!(rig.engine.handle_event(event));
        assert_eq!(
            rig.engine.overlay(overlay).expect("overlay").source_size,
            Some(new_size)
        );

        // The backend looks at the title about once a second.
        window.setTitle(&NSString::from_str("ULO renamed window"));
        rig.pump(Duration::from_secs(2));

        // Closing the source ends the session, once, and the overlay stays
        // with its last frame as "source lost". The window object goes too,
        // as it does when another application closes a window: only then
        // does the window server forget the window.
        window.close();
        drop(window);
        let mut ended = Vec::new();
        let mut collect = |rig: &Rig| {
            ended.extend(
                rig.events
                    .try_iter()
                    .filter(|event| matches!(event, BackendEvent::SessionEnded { .. })),
            );
            !ended.is_empty()
        };
        rig.wait_until(Duration::from_secs(10), &mut collect);
        // A second report would arrive soon after the first.
        rig.pump(Duration::from_millis(500));
        collect(&rig);
        println!("    closing the window reported {ended:?}");
        assert!(
            matches!(
                ended[..],
                [BackendEvent::SessionEnded {
                    reason: SessionEndReason::SourceClosed,
                    ..
                }]
            ),
            "exactly one end, because the source closed: {ended:?}"
        );
        assert_eq!(
            rig.engine.overlay(overlay).expect("overlay").state,
            OverlayState::Live,
            "the engine has not heard of it yet"
        );
        assert!(rig.call(|engine| engine.handle_event(ended[0])));
        let lost = rig.engine.overlay(overlay).expect("overlay");
        assert_eq!(lost.state, OverlayState::SourceLost);
        assert_eq!(lost.lost_reason, Some(SessionEndReason::SourceClosed));
        assert_eq!(
            lost.config.source.label.reveal(),
            "ULO renamed window",
            "the window is looked for by the title it had last"
        );
        assert!(
            !rig.diagnostics().live_activity,
            "a lost source costs nothing"
        );

        // The window is gone, so reconnecting fails cleanly.
        let error = rig
            .call(|engine| engine.reconnect_overlay(overlay))
            .expect_err("the source is gone");
        assert_eq!(error, EngineError::Backend(BackendError::SourceNotFound));
        rig.close_all();
        assert_eq!(rig.diagnostics().sessions, 0);
        Ok(())
    }

    // ---- Phase 8: sources that go away and come back ----

    /// Tells the app what the system tells it when the displays change.
    fn say_displays_changed() {
        // SAFETY: the name is a constant of AppKit, and nothing is attached.
        unsafe {
            NSNotificationCenter::defaultCenter().postNotificationName_object(
                NSApplicationDidChangeScreenParametersNotification,
                None,
            );
        }
    }

    fn changed_displays_are_reported_and_move_no_overlay(mtm: MainThreadMarker) -> Outcome {
        let mut rig = Rig::synthetic(mtm);
        let monitor = rig.monitor();
        let id = rig.create(CreateOverlay {
            frame: Some(START),
            ..CreateOverlay::of(monitor)
        });
        let placed = rig.probe(id);
        assert_eq!(rig.engine.recovery_wanted(), None);

        // The system moves the window, as it does when a display goes away,
        // and says that the displays changed.
        let (x, y, width, height) = placed.points;
        let window = NSApplication::sharedApplication(mtm)
            .windows()
            .iter()
            .find(|window| {
                let frame = window.frame();
                window.isVisible()
                    && (frame.origin.x, frame.origin.y) == (x, y)
                    && (frame.size.width, frame.size.height) == (width, height)
            })
            .expect("the overlay's window");
        window.setFrameOrigin(CGPoint::new(x + 60.0, y - 40.0));
        assert_ne!(rig.probe(id).points, placed.points);
        say_displays_changed();

        let mut reported = Vec::new();
        assert!(
            rig.wait_until(Duration::from_secs(5), |rig| {
                reported.extend(rig.events.try_iter());
                reported.contains(&BackendEvent::DesktopChanged)
            }),
            "the change was not reported: {reported:?}"
        );
        assert_eq!(
            rig.probe(id).points,
            placed.points,
            "the overlay is back in its place"
        );
        assert_eq!(rig.probe(id).frame, START);
        rig.engine.handle_event(BackendEvent::DesktopChanged);
        assert!(rig.engine.recovery_wanted().is_some());
        assert!(
            !rig.call(|engine| engine.recover()),
            "it can be reached where it is"
        );
        assert_eq!(rig.recorded_frame(id), START);
        assert_eq!(rig.engine.recovery_wanted(), None);
        rig.close_all();
        Ok(())
    }

    fn a_saved_overlay_of_a_display_opens_on_it_or_waits_out_of_sight(
        mtm: MainThreadMarker,
    ) -> Outcome {
        if !capture::has_permission() {
            return Err("Screen Recording permission is not granted".to_owned());
        }
        let mut rig = Rig::new(mtm, MacBackendOptions::default());
        let monitor = rig.monitor();
        let id = rig.create(request(monitor, 0, RefreshRate::Fps30));
        let saved = rig
            .call(|engine| engine.describe_for_saving(&[id]))
            .expect("describe");
        assert!(!saved[0].source.ambiguous);
        rig.close_all();

        let mut elsewhere = saved.clone();
        elsewhere[0].source.stable_key = "another display".into();
        let mut opened = rig.call(|engine| engine.restore_overlays(elsewhere, &[]));
        let waiting = opened.remove(0).expect("restore");
        assert_eq!(waiting.lost_reason, Some(SessionEndReason::NotRestored));
        assert!(!rig.probe(waiting.id).visible, "no empty window is shown");
        assert_eq!(rig.diagnostics().sessions, 0);

        // The app's only window is off the screen. A capture of the display
        // must be able to leave the app out all the same.
        let connected = rig
            .call(|engine| engine.reconnect_overlay_to(waiting.id, monitor))
            .expect("connect to the picked display");
        assert_eq!(connected.state, OverlayState::Live);
        assert!(rig.probe(waiting.id).visible);
        assert!(
            rig.wait_until(Duration::from_secs(10), |rig| rig.presented(waiting.id)
                >= 1),
            "the display's picture reaches the overlay"
        );
        rig.close_all();

        let mut opened = rig.call(|engine| engine.restore_overlays(saved, &[]));
        let direct = opened.remove(0).expect("restore");
        assert_eq!(direct.state, OverlayState::Live);
        assert_eq!(direct.config.frame, frame(0));
        assert_eq!(direct.config.source.target, monitor);
        assert!(
            rig.wait_until(Duration::from_secs(10), |rig| rig.presented(direct.id) >= 1),
            "the saved overlay shows its display"
        );
        rig.close_all();
        Ok(())
    }

    fn an_overlay_takes_the_window_picked_for_it(mtm: MainThreadMarker) -> Outcome {
        if !capture::has_permission() {
            return Err("Screen Recording permission is not granted".to_owned());
        }
        const TITLE: &str = "ULO recovery source";
        // Only a test captures a window of its own process.
        let mut rig = Rig::new(
            mtm,
            MacBackendOptions {
                capture_own_windows: true,
                ..MacBackendOptions::default()
            },
        );
        let window = test_window(mtm, TITLE);
        let target = CaptureTarget::window(window.windowNumber() as u64);
        standalone::pump(mtm, Duration::from_millis(500));
        let overlay = rig.create(request(target, 0, RefreshRate::Fps30));
        window.close();
        drop(window);
        let mut ended = None;
        rig.wait_until(Duration::from_secs(10), |rig| {
            ended = rig
                .events
                .try_iter()
                .find(|event| matches!(event, BackendEvent::SessionEnded { .. }));
            ended.is_some()
        });
        let ended = ended.expect("the closed window ends its capture");
        rig.call(|engine| engine.handle_event(ended));
        assert_eq!(
            rig.engine.overlay(overlay).expect("overlay").state,
            OverlayState::SourceLost
        );

        let window = test_window(mtm, TITLE);
        let target = CaptureTarget::window(window.windowNumber() as u64);
        standalone::pump(mtm, Duration::from_millis(500));
        // This program has no bundle identifier, so nothing proves that the
        // window is its own: the user has to say so.
        assert!(!rig.call(|engine| engine.recover()));
        let candidates = rig
            .call(|engine| engine.recovery_candidates(overlay))
            .expect("candidates");
        assert!(
            candidates
                .iter()
                .any(|candidate| candidate.target == target && candidate.label.reveal() == TITLE),
            "the window can be picked"
        );
        let back = rig
            .call(|engine| engine.reconnect_overlay_to(overlay, target))
            .expect("connect to the picked window");
        assert_eq!(back.state, OverlayState::Live);
        let before = rig.presented(overlay);
        assert!(
            rig.wait_until(Duration::from_secs(10), |rig| rig.presented(overlay)
                > before),
            "the window's picture reaches the overlay"
        );
        rig.close_all();
        window.close();
        Ok(())
    }

    // ---- Phase 5: how an overlay looks and how it answers the pointer ----

    const START: Rect = Rect::new(300, 200, 320, 180);

    fn dressed() -> OverlayStyle {
        OverlayStyle {
            corner_radius: 12,
            border_width: 2,
            border_color: Color::rgba(255, 0, 0, 255),
            shadow: true,
            background: Color::BLACK,
        }
    }

    fn window_attributes_are_set_and_read_back(mtm: MainThreadMarker) -> Outcome {
        let mut rig = Rig::synthetic(mtm);
        let monitor = rig.monitor();
        let id = rig.create(CreateOverlay {
            frame: Some(START),
            opacity_percent: Some(70),
            always_on_top: Some(false),
            style: Some(dressed()),
            ..CreateOverlay::of(monitor)
        });
        let probe = rig.probe(id);
        assert_eq!(probe.frame, START);
        assert_eq!(
            probe.pixel_size,
            START.size(),
            "one pixel per desktop pixel"
        );
        assert!(probe.visible);
        assert_eq!(probe.opacity_percent, 70);
        assert!(!probe.always_on_top && !probe.click_through && !probe.excluded_from_capture);
        assert!(probe.has_shadow, "the system draws the shadow");
        assert!(!probe.opaque, "round corners let the desktop through");
        // The window covers the frame: its size in points times the scale
        // of its display is the frame's size in pixels.
        let scale = f64::from(probe.scale_percent) / 100.0;
        assert!((probe.points.2 * scale - 320.0).abs() < 1.0, "{probe:?}");
        assert!((probe.points.3 * scale - 180.0).abs() < 1.0, "{probe:?}");
        assert!(
            rig.wait_until(Duration::from_secs(5), |rig| rig.presented(id) >= 3),
            "a dressed overlay draws"
        );
        assert_eq!(rig.stats(id).failed, 0);

        rig.update(
            id,
            OverlayPatch {
                opacity_percent: Some(100),
                always_on_top: Some(true),
                click_through: Some(true),
                exclude_from_capture: Some(true),
                style: Some(OverlayStyle::default()),
                frame: Some(Rect::new(340, 260, 400, 240)),
                ..OverlayPatch::default()
            },
        );
        let probe = rig.probe(id);
        assert_eq!(probe.frame, Rect::new(340, 260, 400, 240));
        assert_eq!(probe.pixel_size, Size::new(400, 240));
        assert_eq!(probe.opacity_percent, 100);
        assert!(probe.always_on_top && probe.click_through && probe.excluded_from_capture);
        assert!(!probe.has_shadow && probe.opaque, "the bare picture again");

        // A see-through background alone makes the picture non-opaque.
        rig.update(
            id,
            OverlayPatch {
                style: Some(OverlayStyle {
                    background: Color::rgba(0, 0, 0, 0),
                    ..OverlayStyle::default()
                }),
                visible: Some(false),
                ..OverlayPatch::default()
            },
        );
        let probe = rig.probe(id);
        assert!(!probe.opaque && !probe.visible);
        rig.close_all();
        Ok(())
    }

    fn a_reused_window_has_nothing_of_the_overlay_before_it(mtm: MainThreadMarker) -> Outcome {
        let mut rig = Rig::synthetic(mtm);
        let monitor = rig.monitor();
        let first = rig.create(CreateOverlay {
            frame: Some(START),
            opacity_percent: Some(50),
            exclude_from_capture: Some(true),
            always_on_top: Some(false),
            style: Some(dressed()),
            ..CreateOverlay::of(monitor)
        });
        assert!(rig.wait_until(Duration::from_secs(5), |rig| rig.presented(first) >= 2));
        // The pointer rests on it, the controls show, and it is held.
        rig.pointer(first, PointerAction::Move, (START.x + 60, START.y + 120));
        assert!(rig.probe(first).controls_shown);
        rig.pointer(first, DOWN, (START.x + 60, START.y + 120));
        assert!(rig.probe(first).dragging);
        rig.close(first);
        assert_eq!(rig.diagnostics().panels_pooled, 1);

        let second = rig.create(CreateOverlay {
            frame: Some(Rect::new(360, 240, 400, 300)),
            ..CreateOverlay::of(monitor)
        });
        assert_eq!(rig.diagnostics().panels_reused, 1, "the window is reused");
        let probe = rig.probe(second);
        assert_eq!(probe.frame, Rect::new(360, 240, 400, 300));
        assert_eq!(probe.pixel_size, Size::new(400, 300));
        assert_eq!(probe.opacity_percent, 100);
        assert!(probe.always_on_top && !probe.click_through && !probe.excluded_from_capture);
        assert!(!probe.has_shadow && probe.opaque);
        assert!(!probe.controls_shown && !probe.dragging);
        // The hand that held the first overlay holds nothing now.
        rig.pointer(second, PointerAction::Move, (900, 700));
        rig.pointer(second, UP, (900, 700));
        assert_eq!(rig.probe(second).frame, Rect::new(360, 240, 400, 300));
        assert!(rig.deliver_events().is_empty());
        rig.close_all();
        Ok(())
    }

    fn a_frozen_overlay_is_drawn_again_when_its_look_changes(mtm: MainThreadMarker) -> Outcome {
        let mut rig = Rig::synthetic(mtm);
        let monitor = rig.monitor();
        let id = rig.create(CreateOverlay {
            frame: Some(START),
            ..CreateOverlay::of(monitor)
        });
        assert!(rig.wait_until(Duration::from_secs(5), |rig| rig.presented(id) >= 3));
        rig.update(
            id,
            OverlayPatch {
                frozen: Some(true),
                ..OverlayPatch::default()
            },
        );
        // The frame it stops on, and whatever was on its way, lands.
        rig.pump(Duration::from_millis(300));
        rig.reset_stats();
        rig.pump(Duration::from_millis(300));
        assert_eq!(rig.stats(id).received, 0, "a frozen overlay draws nothing");

        // A new look is drawn at once, from the frame it stopped on.
        rig.update(
            id,
            OverlayPatch {
                style: Some(dressed()),
                ..OverlayPatch::default()
            },
        );
        assert!(
            rig.wait_until(Duration::from_secs(3), |rig| rig.presented(id) >= 1),
            "the new look is drawn while frozen"
        );
        // And so is a new size.
        rig.update(
            id,
            OverlayPatch {
                frame: Some(Rect::new(300, 200, 480, 270)),
                ..OverlayPatch::default()
            },
        );
        assert!(
            rig.wait_until(Duration::from_secs(3), |rig| rig.presented(id) >= 2),
            "the new size is drawn while frozen"
        );
        rig.pump(Duration::from_millis(400));
        let frozen = rig.stats(id);
        assert!(
            frozen.received <= 3,
            "one picture per change, not a stream: {frozen:?}"
        );
        assert_eq!(frozen.failed, 0);

        rig.update(
            id,
            OverlayPatch {
                frozen: Some(false),
                ..OverlayPatch::default()
            },
        );
        assert!(
            rig.wait_until(Duration::from_secs(5), |rig| rig.presented(id) >= 8),
            "frames return when it runs again"
        );
        rig.close_all();
        Ok(())
    }

    fn privacy_mode_takes_sensitive_overlays_off_the_screen(mtm: MainThreadMarker) -> Outcome {
        let mut rig = Rig::synthetic(mtm);
        let monitor = rig.monitor();
        let private = rig.create(CreateOverlay {
            frame: Some(frame(0)),
            sensitive: Some(true),
            ..CreateOverlay::of(monitor)
        });
        let public = rig.create(CreateOverlay {
            frame: Some(frame(1)),
            ..CreateOverlay::of(monitor)
        });
        assert!(rig.probe(private).visible && rig.probe(public).visible);

        assert!(rig.call(|engine| engine.set_privacy_mode(true)));
        assert!(!rig.probe(private).visible, "the sensitive one is gone");
        assert!(rig.probe(public).visible, "the other one stays");
        let info = rig.engine.overlay(private).expect("overlay");
        assert!(info.hidden_by_privacy_mode && info.config.visible);

        assert!(rig.call(|engine| engine.set_privacy_mode(false)));
        assert!(rig.probe(private).visible, "and back when the mode ends");
        rig.reset_stats();
        assert!(
            rig.wait_until(Duration::from_secs(5), |rig| rig.presented(private) >= 2),
            "it draws again"
        );
        rig.close_all();
        Ok(())
    }

    fn the_user_moves_an_overlay_and_the_engine_learns_where_it_went(
        mtm: MainThreadMarker,
    ) -> Outcome {
        let mut rig = Rig::synthetic(mtm);
        let monitor = rig.monitor();
        let id = rig.create(CreateOverlay {
            frame: Some(START),
            snap: Some(false),
            ..CreateOverlay::of(monitor)
        });
        let before = rig.probe(id);
        let scale = f64::from(before.scale_percent) / 100.0;

        // Held by its body, the overlay goes where the pointer goes.
        rig.pointer(id, DOWN, (460, 290));
        assert!(rig.probe(id).dragging, "the overlay is held");
        rig.pointer(id, PointerAction::Move, (360, 390));
        assert_eq!(rig.probe(id).frame, Rect::new(200, 300, 320, 180));
        rig.pointer(id, PointerAction::Move, (540, 250));
        let landed = Rect::new(380, 160, 320, 180);
        let held = rig.probe(id);
        assert_eq!(held.frame, landed);
        // The window itself went along: 80 pixels right and 40 up, and
        // AppKit counts upwards.
        assert!(
            (held.points.0 - before.points.0 - 80.0 / scale).abs() < 1.0
                && (held.points.1 - before.points.1 - 40.0 / scale).abs() < 1.0,
            "from {before:?} to {held:?}"
        );
        assert_eq!(
            rig.recorded_frame(id),
            START,
            "nothing is reported while the overlay is on its way"
        );
        assert!(rig.deliver_events().is_empty());
        // A change that has nothing to do with the frame leaves it in the hand.
        rig.update(
            id,
            OverlayPatch {
                opacity_percent: Some(60),
                ..OverlayPatch::default()
            },
        );
        let probe = rig.probe(id);
        assert!(probe.dragging && probe.frame == landed && probe.opacity_percent == 60);

        rig.pointer(id, UP, (540, 250));
        assert!(!rig.probe(id).dragging);
        let events = rig.deliver_events();
        assert_eq!(
            events,
            [BackendEvent::SurfaceMoved {
                overlay: id,
                frame: landed
            }],
            "one report, when the overlay is let go"
        );
        assert_eq!(rig.recorded_frame(id), landed);
        let probe = rig.probe(id);
        assert_eq!(probe.frame, landed);
        assert_eq!(
            probe.points, held.points,
            "the engine's answer moves nothing"
        );

        // Moves of the pointer after that do nothing.
        rig.pointer(id, PointerAction::Move, (300, 300));
        assert_eq!(rig.probe(id).frame, landed);

        // The description wins over the hand: a frame given mid-drag ends it.
        rig.pointer(id, DOWN, (540, 250));
        rig.pointer(id, PointerAction::Move, (560, 270));
        assert_eq!(rig.probe(id).frame, Rect::new(400, 180, 320, 180));
        rig.update(
            id,
            OverlayPatch {
                frame: Some(START),
                ..OverlayPatch::default()
            },
        );
        let probe = rig.probe(id);
        assert!(!probe.dragging && probe.frame == START, "{probe:?}");
        assert!(
            (probe.points.0 - before.points.0).abs() < 1.0
                && (probe.points.1 - before.points.1).abs() < 1.0,
            "the window is back where it began"
        );
        rig.pointer(id, UP, (560, 270));
        assert!(
            rig.deliver_events().is_empty(),
            "a drag that was ended reports nothing"
        );

        // Let go twice before the engine hears of the first time: its
        // answer to the first report does not take the overlay back.
        rig.pointer(id, DOWN, (460, 290));
        rig.pointer(id, PointerAction::Move, (480, 310));
        rig.pointer(id, UP, (480, 310));
        rig.pointer(id, DOWN, (480, 310));
        rig.pointer(id, PointerAction::Move, (520, 350));
        rig.pointer(id, UP, (520, 350));
        let second = Rect::new(360, 260, 320, 180);
        let at_second = rig.probe(id);
        assert_eq!(at_second.frame, second);
        assert_eq!(rig.deliver_events().len(), 2);
        assert_eq!(rig.recorded_frame(id), second);
        let probe = rig.probe(id);
        assert_eq!(probe.frame, second);
        assert_eq!(probe.points, at_second.points, "the answers move nothing");
        rig.update(
            id,
            OverlayPatch {
                frame: Some(START),
                ..OverlayPatch::default()
            },
        );
        assert_eq!(rig.probe(id).frame, START);

        // A drag that ends because the overlay stops taking the pointer
        // ends where the window is, and the engine learns it.
        rig.pointer(id, DOWN, (460, 290));
        rig.pointer(id, PointerAction::Move, (480, 310));
        let left_at = Rect::new(320, 220, 320, 180);
        assert_eq!(rig.probe(id).frame, left_at);
        rig.update(
            id,
            OverlayPatch {
                click_through: Some(true),
                ..OverlayPatch::default()
            },
        );
        assert_eq!(
            rig.deliver_events(),
            [BackendEvent::SurfaceMoved {
                overlay: id,
                frame: left_at
            }]
        );
        assert_eq!(rig.recorded_frame(id), left_at);
        let probe = rig.probe(id);
        assert!(!probe.dragging && probe.frame == left_at, "{probe:?}");
        rig.close_all();
        Ok(())
    }

    fn an_edge_resizes_and_a_locked_overlay_keeps_its_proportions(
        mtm: MainThreadMarker,
    ) -> Outcome {
        let mut rig = Rig::synthetic(mtm);
        let monitor = rig.monitor();
        let id = rig.create(CreateOverlay {
            frame: Some(START),
            snap: Some(false),
            ..CreateOverlay::of(monitor)
        });
        assert!(rig.wait_until(Duration::from_secs(5), |rig| rig.presented(id) >= 3));

        // The right edge, in the middle of its height: only the width follows.
        rig.pointer(id, DOWN, (START.x + 319, START.y + 90));
        rig.pointer(id, PointerAction::Move, (START.x + 379, START.y + 120));
        let wide = Rect::new(300, 200, 380, 180);
        let probe = rig.probe(id);
        assert_eq!(probe.frame, wide);
        assert_eq!(
            probe.pixel_size,
            wide.size(),
            "the picture has the new size while the edge is still held"
        );
        rig.pointer(id, UP, (START.x + 379, START.y + 120));
        assert_eq!(
            rig.deliver_events(),
            [BackendEvent::SurfaceMoved {
                overlay: id,
                frame: wide
            }]
        );
        assert_eq!(rig.recorded_frame(id), wide);
        rig.reset_stats();
        assert!(
            rig.wait_until(Duration::from_secs(5), |rig| rig.presented(id) >= 3),
            "the overlay keeps drawing at its new size"
        );
        assert_eq!(rig.stats(id).failed, 0);

        // The top-left corner with the proportions locked (19 to 9 now):
        // the opposite corner stays, and the shape too.
        rig.update(
            id,
            OverlayPatch {
                aspect_locked: Some(true),
                ..OverlayPatch::default()
            },
        );
        rig.pointer(id, DOWN, (300, 200));
        rig.pointer(id, PointerAction::Move, (200, 190));
        rig.pointer(id, UP, (200, 190));
        let frame = rig.probe(id).frame;
        assert_eq!(
            (frame.x + frame.width as i32, frame.y + frame.height as i32),
            (680, 380),
            "the corner that was not held stays where it is"
        );
        assert!(frame.width > 380, "{frame:?}");
        let off = i64::from(frame.width) * 9 - i64::from(frame.height) * 19;
        assert!(off.abs() <= 19, "{frame:?} is not 19 to 9");
        // Shift turns the lock off for one drag: only the width follows.
        rig.deliver_events();
        let locked = rig.recorded_frame(id);
        assert_eq!(locked, frame);
        let right = (frame.x + frame.width as i32 - 1, frame.y + 60);
        let free = DragKeys {
            flip_aspect_lock: true,
            ..DragKeys::default()
        };
        rig.pointer(id, DOWN, right);
        rig.pointer_with(id, PointerAction::Move, (right.0 - 50, right.1), free);
        rig.pointer(id, UP, (right.0 - 50, right.1));
        let narrow = rig.probe(id).frame;
        assert_eq!(
            (narrow.width, narrow.height),
            (frame.width - 50, frame.height)
        );
        rig.close_all();
        Ok(())
    }

    fn a_dragged_overlay_snaps_to_other_overlays(mtm: MainThreadMarker) -> Outcome {
        let mut rig = Rig::synthetic(mtm);
        let monitor = rig.monitor();
        let start = Rect::new(300, 200, 240, 180);
        let id = rig.create(CreateOverlay {
            frame: Some(start),
            ..CreateOverlay::of(monitor)
        });
        // A second overlay to the right, with a gap.
        let other = Rect::new(620, 200, 200, 180);
        rig.create(CreateOverlay {
            frame: Some(other),
            ..CreateOverlay::of(monitor)
        });

        let hold = (start.x + 120, start.y + 90);
        rig.pointer(id, DOWN, hold);
        // Its right edge 5 pixels from the other overlay's left: they touch.
        rig.pointer(id, PointerAction::Move, (hold.0 + 75, hold.1));
        let touching = Rect::new(other.x - 240, start.y, 240, 180);
        assert_eq!(rig.probe(id).frame, touching);
        // With Option held it is exactly where the pointer has it.
        let free = DragKeys {
            no_snap: true,
            ..DragKeys::default()
        };
        rig.pointer_with(id, PointerAction::Move, (hold.0 + 75, hold.1), free);
        assert_eq!(rig.probe(id).frame, Rect::new(375, 200, 240, 180));
        // Far from everything it is free without any key.
        rig.pointer(id, PointerAction::Move, (hold.0 - 60, hold.1 + 150));
        assert_eq!(rig.probe(id).frame, Rect::new(240, 350, 240, 180));
        rig.pointer(id, PointerAction::Move, (hold.0 + 75, hold.1));
        rig.pointer(id, UP, (hold.0 + 75, hold.1));
        rig.deliver_events();
        assert_eq!(rig.recorded_frame(id), touching);
        rig.close_all();
        Ok(())
    }

    /// The middle of a floating control, in desktop pixels.
    fn middle_of(rig: &Rig, id: OverlayId, control: OverlayControl) -> (i32, i32) {
        let probe = rig.probe(id);
        let layout = ControlLayout::for_surface(probe.frame.size(), probe.scale_percent)
            .expect("room for the controls");
        let place = layout
            .buttons
            .iter()
            .find(|(candidate, _)| *candidate == control)
            .expect("the control")
            .1;
        (
            probe.frame.x + place.x + (place.width / 2) as i32,
            probe.frame.y + place.y + (place.height / 2) as i32,
        )
    }

    fn the_controls_show_under_the_pointer_and_do_what_they_stand_for(
        mtm: MainThreadMarker,
    ) -> Outcome {
        let mut rig = Rig::synthetic(mtm);
        let monitor = rig.monitor();
        let id = rig.create(CreateOverlay {
            frame: Some(START),
            ..CreateOverlay::of(monitor)
        });
        assert!(rig.wait_until(Duration::from_secs(5), |rig| rig.presented(id) >= 2));
        let body = (START.x + 60, START.y + 140);
        assert!(!rig.probe(id).controls_shown, "nothing shows by itself");
        rig.pointer(id, PointerAction::Move, body);
        assert!(
            rig.probe(id).controls_shown,
            "the controls show while the pointer is on the overlay"
        );
        rig.pointer(id, PointerAction::Leave, (0, 0));
        assert!(!rig.probe(id).controls_shown, "and go when it leaves");
        rig.pointer(id, PointerAction::Move, body);

        // A press that is let go somewhere else does nothing.
        let freeze = middle_of(&rig, id, OverlayControl::ToggleFrozen);
        rig.pointer(id, DOWN, freeze);
        assert!(
            !rig.probe(id).dragging,
            "a control does not move the overlay"
        );
        rig.pointer(id, UP, body);
        assert!(rig.deliver_events().is_empty());

        // Freeze.
        rig.click(id, freeze);
        assert_eq!(
            rig.deliver_events(),
            [BackendEvent::ControlPressed {
                overlay: id,
                control: OverlayControl::ToggleFrozen
            }]
        );
        let info = rig.engine.overlay(id).expect("overlay");
        assert!(info.frozen, "the first control freezes the overlay");
        assert_eq!(info.config.frame, START);
        assert!(rig.probe(id).controls_shown, "the controls stay, repainted");

        // The controls go while the overlay is dragged and come back after.
        rig.pointer(id, DOWN, body);
        let probe = rig.probe(id);
        assert!(probe.dragging && !probe.controls_shown);
        rig.pointer(id, UP, body);
        assert!(rig.probe(id).controls_shown);
        assert!(rig.deliver_events().is_empty(), "it was not moved");

        // And run again.
        rig.click(id, freeze);
        rig.deliver_events();
        assert!(!rig.engine.overlay(id).expect("overlay").frozen);

        // Close.
        let close = middle_of(&rig, id, OverlayControl::Close);
        rig.click(id, close);
        rig.deliver_events();
        assert!(
            rig.engine.overlay(id).is_err(),
            "the last control closes the overlay"
        );
        assert_eq!(rig.diagnostics().sessions, 0);
        Ok(())
    }

    fn an_overlay_the_mouse_passes_through_shows_no_controls(mtm: MainThreadMarker) -> Outcome {
        let mut rig = Rig::synthetic(mtm);
        let monitor = rig.monitor();
        let id = rig.create(CreateOverlay {
            frame: Some(START),
            ..CreateOverlay::of(monitor)
        });
        let body = (START.x + 60, START.y + 140);
        rig.pointer(id, PointerAction::Move, body);
        assert!(rig.probe(id).controls_shown);

        // The control that lets the mouse through takes the controls with it.
        let through = middle_of(&rig, id, OverlayControl::EnableClickThrough);
        rig.click(id, through);
        rig.deliver_events();
        let probe = rig.probe(id);
        assert!(
            probe.click_through,
            "the middle control lets the mouse through"
        );
        assert!(!probe.controls_shown);
        assert!(
            rig.engine
                .overlay(id)
                .is_ok_and(|info| info.config.click_through)
        );
        // Nothing the pointer does reaches it now.
        rig.pointer(id, PointerAction::Move, body);
        rig.pointer(id, DOWN, body);
        rig.pointer(id, PointerAction::Move, (body.0 + 50, body.1));
        rig.pointer(id, UP, (body.0 + 50, body.1));
        let probe = rig.probe(id);
        assert!(!probe.controls_shown && !probe.dragging && probe.frame == START);
        assert!(rig.deliver_events().is_empty());

        // An overlay without controls shows none either.
        rig.update(
            id,
            OverlayPatch {
                click_through: Some(false),
                show_controls: Some(false),
                ..OverlayPatch::default()
            },
        );
        rig.pointer(id, PointerAction::Move, body);
        assert!(!rig.probe(id).controls_shown);
        rig.close_all();
        Ok(())
    }

    // ---- Interactive mode -----------------------------------------------

    /// An interactive overlay at half the size of the generated source, so
    /// the overlay's pixel (x, y) shows the source's pixel (2x + 1, 2y + 1).
    const HALF: Rect = Rect::new(300, 200, 320, 180);

    fn interactive(rig: &mut Rig) -> OverlayId {
        let monitor = rig.monitor();
        let id = rig.create(CreateOverlay {
            frame: Some(HALF),
            ..CreateOverlay::of(monitor)
        });
        set_interactive(rig, id, true);
        id
    }

    fn set_interactive(rig: &mut Rig, id: OverlayId, on: bool) {
        rig.update(
            id,
            OverlayPatch {
                interactive: Some(on),
                ..OverlayPatch::default()
            },
        );
    }

    /// A place on the picture, clear of the edges and the controls.
    const fn on_picture(x: i32, y: i32) -> (i32, i32) {
        (HALF.x + x, HALF.y + y)
    }

    /// What the source got: `count` inputs, or fewer when no more come.
    fn forwarded(rig: &Rig, count: usize) -> Vec<(PointerInput, (i32, i32))> {
        let mut got: Vec<SourceInput> = Vec::new();
        rig.wait_until(Duration::from_secs(3), |rig| {
            got.extend(rig.engine.backend().take_forwarded_input());
            got.len() >= count
        });
        // Anything that was not expected would come right behind.
        rig.pump(Duration::from_millis(50));
        got.extend(rig.engine.backend().take_forwarded_input());
        got.iter()
            .map(|input| (input.input, (input.at.x, input.at.y)))
            .collect()
    }

    fn an_interactive_overlay_gives_the_pointer_to_its_source(mtm: MainThreadMarker) -> Outcome {
        let mut rig = Rig::synthetic(mtm);
        let id = interactive(&mut rig);
        let (press, release) = (
            |button, clicks| PointerAction::Down { button, clicks },
            |button| PointerAction::Up { button },
        );
        let at = on_picture(60, 120);
        rig.pointer(id, PointerAction::Move, at);
        rig.pointer(id, press(PointerButton::Left, 1), at);
        rig.pointer(id, release(PointerButton::Left), at);
        rig.pointer(id, press(PointerButton::Left, 2), at);
        rig.pointer(id, release(PointerButton::Left), at);
        rig.pointer(id, press(PointerButton::Right, 1), at);
        rig.pointer(id, release(PointerButton::Right), at);
        rig.pointer(id, PointerAction::Scroll { x: 0, y: -40 }, at);
        rig.pointer(id, PointerAction::Leave, (0, 0));
        let down = |button, clicks| PointerInput::Down { button, clicks };
        let up = |button| PointerInput::Up { button };
        let expected = [
            PointerInput::Move,
            down(PointerButton::Left, 1),
            up(PointerButton::Left),
            down(PointerButton::Left, 2),
            up(PointerButton::Left),
            down(PointerButton::Right, 1),
            up(PointerButton::Right),
            PointerInput::Scroll { x: 0, y: -40 },
            PointerInput::Leave,
        ]
        .map(|input| (input, (121, 241)));
        assert_eq!(forwarded(&rig, expected.len()), expected);

        // A drag goes on beside the overlay, along the picture's edge.
        rig.pointer(id, DOWN, at);
        rig.pointer(id, PointerAction::Move, (HALF.right() as i32 + 500, at.1));
        assert_eq!(
            forwarded(&rig, 2),
            [
                (down(PointerButton::Left, 1), (121, 241)),
                (PointerInput::Move, (639, 241))
            ]
        );
        let probe = rig.probe(id);
        assert!(!probe.dragging && probe.frame == HALF, "the overlay stays");
        rig.pointer(id, UP, (HALF.right() as i32 + 500, at.1));
        assert_eq!(
            forwarded(&rig, 2),
            [
                (up(PointerButton::Left), (639, 241)),
                (PointerInput::Leave, (639, 241))
            ]
        );
        assert!(!rig.probe(id).controls_shown, "the pointer is elsewhere");

        // Through a crop the point is another one.
        rig.update(
            id,
            OverlayPatch {
                crop: Some(Some(Rect::new(320, 180, 320, 180))),
                ..OverlayPatch::default()
            },
        );
        rig.click(id, at);
        assert_eq!(
            forwarded(&rig, 2),
            [
                (down(PointerButton::Left, 1), (380, 300)),
                (up(PointerButton::Left), (380, 300))
            ]
        );
        rig.close_all();
        Ok(())
    }

    fn what_is_the_overlays_own_stays_with_an_interactive_overlay(
        mtm: MainThreadMarker,
    ) -> Outcome {
        let mut rig = Rig::synthetic(mtm);
        let id = interactive(&mut rig);
        let at = on_picture(60, 120);
        rig.pointer(id, PointerAction::Move, at);
        assert!(rig.probe(id).controls_shown);
        forwarded(&rig, 1);

        // The edge resizes.
        let edge = (HALF.right() as i32 - 1, at.1);
        rig.pointer(id, PointerAction::Move, edge);
        rig.pointer(id, DOWN, edge);
        rig.pointer(id, PointerAction::Move, (edge.0 + 40, edge.1));
        assert!(rig.probe(id).dragging);
        rig.pointer(id, UP, (edge.0 + 40, edge.1));
        rig.deliver_events();
        assert_eq!(rig.recorded_frame(id).width, HALF.width + 40);
        assert_eq!(
            forwarded(&rig, 1),
            [(PointerInput::Leave, (121, 241))],
            "the source only learns that the pointer is gone"
        );

        // Option gives the picture back to the overlay.
        let option = DragKeys {
            no_snap: true,
            ..DragKeys::default()
        };
        let before = rig.recorded_frame(id);
        rig.pointer_with(id, DOWN, at, option);
        rig.pointer_with(id, PointerAction::Move, (at.0 + 30, at.1 + 20), option);
        rig.pointer_with(id, UP, (at.0 + 30, at.1 + 20), option);
        rig.deliver_events();
        let after = rig.recorded_frame(id);
        assert_eq!((after.x, after.y), (before.x + 30, before.y + 20));
        assert!(forwarded(&rig, 1).is_empty());

        // A frozen picture is not what the source shows, so it takes no click.
        rig.update(
            id,
            OverlayPatch {
                frozen: Some(true),
                ..OverlayPatch::default()
            },
        );
        rig.click(id, (after.x + 60, after.y + 120));
        assert!(forwarded(&rig, 1).is_empty());
        rig.close_all();
        Ok(())
    }

    fn no_button_stays_down_when_interactive_mode_ends(mtm: MainThreadMarker) -> Outcome {
        let mut rig = Rig::synthetic(mtm);
        let id = interactive(&mut rig);
        let at = on_picture(60, 120);
        let down = (
            PointerInput::Down {
                button: PointerButton::Left,
                clicks: 1,
            },
            (121, 241),
        );
        let let_go = [
            (
                PointerInput::Up {
                    button: PointerButton::Left,
                },
                (121, 241),
            ),
            (PointerInput::Leave, (121, 241)),
        ];
        rig.pointer(id, DOWN, at);
        assert_eq!(forwarded(&rig, 1), [down]);
        set_interactive(&mut rig, id, false);
        assert_eq!(forwarded(&rig, 2), let_go, "turned off during a press");
        rig.pointer(id, UP, at);
        assert!(forwarded(&rig, 1).is_empty());
        assert!(!rig.probe(id).dragging);

        // Put elsewhere, as when its display went away: seen from the new
        // place, the pointer would be over another part of the source.
        set_interactive(&mut rig, id, true);
        rig.pointer(id, DOWN, at);
        assert_eq!(forwarded(&rig, 1), [down]);
        let aside = Rect::new(HALF.x + 40, HALF.y + 30, HALF.width, HALF.height);
        for frame in [aside, HALF] {
            rig.update(
                id,
                OverlayPatch {
                    frame: Some(frame),
                    ..OverlayPatch::default()
                },
            );
        }
        assert_eq!(forwarded(&rig, 2), let_go, "moved during a press");
        let outside = (HALF.right() as i32 + 500, at.1);
        rig.pointer(id, PointerAction::Move, outside);
        assert!(!rig.probe(id).controls_shown, "the pointer is elsewhere");
        rig.pointer(id, UP, outside);
        assert!(!rig.probe(id).controls_shown, "the pointer is elsewhere");
        assert!(forwarded(&rig, 1).is_empty());
        // The next pointer on it is a new one.
        rig.pointer(id, PointerAction::Move, at);
        assert!(rig.probe(id).controls_shown);
        assert_eq!(forwarded(&rig, 1), [(PointerInput::Move, (121, 241))]);

        // While the displays change, the window can be anywhere.
        rig.pointer(id, DOWN, at);
        assert_eq!(forwarded(&rig, 1), [down]);
        say_displays_changed();
        rig.pointer(id, PointerAction::Move, (at.0 + 50, at.1));
        rig.pointer(id, UP, (at.0 + 50, at.1));
        assert_eq!(forwarded(&rig, 2), let_go, "the displays changed");
        assert!(rig.wait_until(Duration::from_secs(5), |rig| {
            rig.events
                .try_iter()
                .any(|event| event == BackendEvent::DesktopChanged)
        }));

        rig.pointer(id, DOWN, at);
        assert_eq!(forwarded(&rig, 1), [down]);
        rig.close(id);
        assert_eq!(forwarded(&rig, 2), let_go, "closed during a press");
        Ok(())
    }

    fn another_application_gets_the_clicks_on_an_overlay(mtm: MainThreadMarker) -> Outcome {
        if !capture::has_permission() {
            return Err("Screen Recording permission is not granted".to_owned());
        }
        let helper = Helper::start();
        let mut rig = Rig::new(mtm, MacBackendOptions::default());
        let target = CaptureTarget::window(helper.window);
        // The window server can take a moment to tell of a new window.
        let listed = (0..50).any(|_| {
            rig.pump(Duration::from_millis(200));
            rig.call(|engine| engine.list_sources())
                .expect("list sources")
                .windows
                .iter()
                .any(|window| window.id == helper.window)
        });
        assert!(listed, "the helper's window is there");
        let id = rig.create(CreateOverlay {
            frame: Some(HALF),
            ..CreateOverlay::of(target)
        });
        let size = rig
            .engine
            .overlay(id)
            .expect("overlay")
            .source_size
            .expect("a size");
        // As large as the source: a pixel of one is a pixel of the other.
        let frame = Rect::new(500, 60, size.width, size.height);
        rig.update(
            id,
            OverlayPatch {
                frame: Some(frame),
                interactive: Some(true),
                ..OverlayPatch::default()
            },
        );
        let scale = f64::from(size.width) / helper::CONTENT.0;
        let title_bar = f64::from(size.height) / scale - helper::CONTENT.1;
        let at = |x: f64, y: f64| {
            (
                frame.x + (x * scale) as i32,
                frame.y + ((y + title_bar) * scale) as i32,
            )
        };

        let permitted = rig.call(|engine| engine.input_permission()) == PermissionState::Granted;
        println!("    permission to send input: {permitted}, scale {scale}, title bar {title_bar}");
        rig.click(id, at(50.0, 200.0));
        if !permitted {
            let mut refused = false;
            rig.wait_until(Duration::from_secs(5), |rig| {
                refused |= rig.events.try_iter().any(|event| {
                    event
                        == BackendEvent::InputOutcome {
                            overlay: id,
                            refused: Some(InputRefusal::PermissionMissing),
                        }
                });
                refused
            });
            assert!(refused, "the user learns which permission is missing");
            assert!(helper.got(mtm, 1, Duration::from_millis(500)).is_empty());
            return Err("the permission to send input is not granted".to_owned());
        }
        let near =
            |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() <= 1.0 && (a.1 - b.1).abs() <= 1.0;
        let check = |got: &[Got], expected: &[(&str, (f64, f64), i64)]| {
            let fits = got.len() == expected.len()
                && got.iter().zip(expected).all(|(got, (kind, at, button))| {
                    got.kind == *kind && near(got.at, *at) && got.button == *button
                });
            assert!(fits, "{got:?} instead of {expected:?}");
            // An application that is given an old event takes it for one
            // that waited, and may not count it for a double click.
            assert!(
                got.iter().all(|got| (0.0..2.0).contains(&got.age)),
                "{got:?}"
            );
        };
        let patience = Duration::from_secs(5);
        let (from, to) = ((50.0, 200.0), (90.0, 120.0));
        let got = helper.got(mtm, 2, patience);
        check(&got, &[("down", from, 0), ("up", from, 0)]);
        assert!(got.iter().all(|got| got.clicks == 1));

        rig.pointer(id, DOWN, at(from.0, from.1));
        rig.pointer(id, PointerAction::Move, at(to.0, to.1));
        let got = helper.got(mtm, 2, patience);
        check(&got, &[("down", from, 0), ("drag", to, 0)]);
        rig.pointer(id, UP, at(to.0, to.1));
        check(&helper.got(mtm, 1, patience), &[("up", to, 0)]);

        let button = PointerButton::Right;
        rig.pointer(
            id,
            PointerAction::Down { button, clicks: 1 },
            at(from.0, from.1),
        );
        rig.pointer(id, PointerAction::Up { button }, at(from.0, from.1));
        let got = helper.got(mtm, 2, patience);
        check(&got, &[("down", from, 1), ("up", from, 1)]);

        let button = PointerButton::Middle;
        rig.pointer(
            id,
            PointerAction::Down { button, clicks: 1 },
            at(from.0, from.1),
        );
        rig.pointer(id, PointerAction::Up { button }, at(from.0, from.1));
        println!("    middle button: {:?}", helper.got(mtm, 2, patience));

        // The right half takes no click while its application is not in
        // front, like many views. Nothing brings it there for that.
        rig.click(id, at(350.0, 200.0));
        assert!(helper.got(mtm, 1, Duration::from_millis(500)).is_empty());
        rig.pointer(id, PointerAction::Scroll { x: 0, y: -30 }, at(350.0, 200.0));
        let got = helper.got(mtm, 1, patience);
        check(&got, &[("scroll", (350.0, 200.0), 0)]);
        assert_eq!(got[0].scrolled, (0.0, -30.0));
        assert!(got[0].half == "right");
        rig.close_all();

        // The same place through an overlay of the whole display, under
        // another overlay that lies right on the window.
        let list = rig
            .call(|engine| engine.list_sources())
            .expect("list sources");
        let monitor = list.monitors.first().expect("a display").clone();
        let bounds = list
            .windows
            .iter()
            .find(|window| window.id == helper.window)
            .expect("the helper's window")
            .bounds;
        let whole = CaptureTarget::monitor(monitor.id);
        let frame = Rect::new(
            bounds.right() as i32 + 20,
            monitor.bounds.y + 40,
            monitor.bounds.width / 3,
            monitor.bounds.height / 3,
        );
        let id = rig.create(CreateOverlay {
            frame: Some(frame),
            ..CreateOverlay::of(whole)
        });
        set_interactive(&mut rig, id, true);
        rig.create(CreateOverlay {
            frame: Some(Rect::new(bounds.x + 10, bounds.y + 60, 160, 160)),
            ..CreateOverlay::of(whole)
        });
        let on_display = (
            f64::from(bounds.x) + from.0 * scale,
            f64::from(bounds.y) + (from.1 + title_bar) * scale,
        );
        let spot = (
            frame.x + ((on_display.0 - f64::from(monitor.bounds.x)) / 3.0) as i32,
            frame.y + ((on_display.1 - f64::from(monitor.bounds.y)) / 3.0) as i32,
        );
        rig.click(id, spot);
        let got = helper.got(mtm, 2, patience);
        assert!(
            got.len() == 2
                && got.iter().all(|got| {
                    // One pixel of the overlay is three of the display.
                    (got.at.0 - from.0).abs() <= 4.0 && (got.at.1 - from.1).abs() <= 4.0
                }),
            "{got:?} through the display"
        );
        rig.close_all();
        Ok(())
    }
}
