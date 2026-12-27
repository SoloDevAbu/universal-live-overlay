//! The capture engine on the real macOS backend: overlays created, changed
//! and closed through `ulo_core::engine::Engine`, on a real GPU and window
//! server.
//!
//! As in the application, the engine is called from worker threads while
//! the main thread serves AppKit. Most tests feed the backend generated
//! frames, which need no permission and change with every frame; real
//! ScreenCaptureKit capture is tested where the machine already permits it.
//! AppKit needs the main thread, so this file is its own small harness.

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
    use objc2_app_kit::{NSBackingStoreType, NSColor, NSWindow, NSWindowStyleMask};
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use objc2_foundation::NSString;
    use ulo_core::engine::{
        BackendError, BackendEvent, CaptureTarget, CreateOverlay, Engine, EngineError,
        EngineSettings, EventSink, OverlayId, OverlayPatch, OverlayState, SessionEndReason,
    };
    use ulo_core::{Rect, RefreshRate, Size};
    use ulo_platform_macos::{
        BackendDiagnostics, MacBackend, MacBackendOptions, MainThreadMarker, capture, standalone,
    };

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
    ];

    pub fn run() {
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

    const SETTINGS: EngineSettings = EngineSettings {
        default_refresh_rate: RefreshRate::Fps30,
        default_opacity_percent: 100,
        adaptive_refresh: true,
        resolution_scale_percent: 100,
        exclude_overlays_from_capture: false,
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
}
