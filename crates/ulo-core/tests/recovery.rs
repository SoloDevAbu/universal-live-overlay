//! Losing sources and getting them back, and opening saved overlays, against
//! the fake backend. The question in every test is the same: does an overlay
//! ever show something the user did not choose for it?

use ulo_core::desktop::DesktopLayout;
use ulo_core::engine::fake::{FakeBackend, FakeCall, FakeHandle, sample_sources};
use ulo_core::engine::{
    BackendError, BackendEvent, CaptureTarget, ConfigError, CreateOverlay, Engine, EngineError,
    EngineSettings, Likeness, MonitorInfo, OverlayConfig, OverlayId, OverlayInfo, OverlayPatch,
    OverlayState, PermissionState, SessionEndReason, SourceList, WindowInfo,
};
use ulo_core::plan::Tier;
use ulo_core::{Rect, Size};

const MONITOR: CaptureTarget = CaptureTarget::monitor(1);
const OTHER_MONITOR: CaptureTarget = CaptureTarget::monitor(2);
const WINDOW: CaptureTarget = CaptureTarget::window(101);
const NOT_FOUND: EngineError = EngineError::Backend(BackendError::SourceNotFound);

fn setup() -> (Engine<FakeBackend>, FakeHandle) {
    let backend = FakeBackend::new();
    let fake = backend.handle();
    fake.set_sources(sample_sources());
    (Engine::new(backend, EngineSettings::default()), fake)
}

fn create(engine: &mut Engine<FakeBackend>, target: CaptureTarget) -> OverlayInfo {
    engine
        .create_overlay(&CreateOverlay::of(target))
        .expect("create overlay")
}

fn info(engine: &Engine<FakeBackend>, id: OverlayId) -> OverlayInfo {
    engine.overlay(id).expect("overlay")
}

fn window(id: u64, title: &str) -> WindowInfo {
    WindowInfo {
        id,
        title: title.into(),
        ..sample_sources().windows[0].clone()
    }
}

/// The sample sources with these windows of the sample player instead of its
/// one window.
fn with_player_windows(windows: impl IntoIterator<Item = WindowInfo>) -> SourceList {
    let mut sources = sample_sources();
    sources.windows.remove(0);
    sources.windows.extend(windows);
    sources
}

fn end(
    engine: &mut Engine<FakeBackend>,
    fake: &FakeHandle,
    target: CaptureTarget,
    reason: SessionEndReason,
) {
    let session = fake.session_for(target).expect("one session").id;
    assert!(engine.handle_event(fake.end_session(session, reason)));
}

/// The window behind `WINDOW` closes, and `left` is what is open then.
fn close_window(engine: &mut Engine<FakeBackend>, fake: &FakeHandle, left: Vec<WindowInfo>) {
    fake.set_sources(with_player_windows(left));
    end(engine, fake, WINDOW, SessionEndReason::SourceClosed);
}

fn frozen(frozen: bool) -> OverlayPatch {
    OverlayPatch {
        frozen: Some(frozen),
        ..Default::default()
    }
}

/// What a layout saved from these overlays holds, read back from its JSON.
fn saved(engine: &mut Engine<FakeBackend>, ids: &[OverlayId]) -> Vec<OverlayConfig> {
    let configs = engine.describe_for_saving(ids).expect("describe");
    let json = serde_json::to_string(&configs).expect("write");
    serde_json::from_str(&json).expect("read")
}

/// The same configurations in an app that was just started.
fn restore(
    configs: Vec<OverlayConfig>,
    sources: SourceList,
) -> (Engine<FakeBackend>, FakeHandle, Vec<OverlayInfo>) {
    let (mut engine, fake) = setup();
    fake.set_sources(sources);
    let opened = engine
        .restore_overlays(configs, &[])
        .into_iter()
        .map(|result| result.expect("restore"))
        .collect();
    (engine, fake, opened)
}

// ----------------------------------------------- a source that went away

#[test]
fn a_window_that_is_opened_again_gets_its_overlay_back() {
    let (mut engine, fake) = setup();
    let crop = Rect::new(100, 50, 400, 300);
    let overlay = engine
        .create_overlay(&CreateOverlay {
            crop: Some(crop),
            ..CreateOverlay::of(WINDOW)
        })
        .expect("create");
    assert_eq!(engine.recovery_wanted(), None);
    close_window(&mut engine, &fake, vec![]);
    let reason = engine.recovery_wanted();
    assert!(reason.is_some());

    assert!(!engine.recover(), "it is not back yet");
    assert_eq!(info(&engine, overlay.id).state, OverlayState::SourceLost);
    assert_eq!(engine.recovery_wanted(), reason, "and nothing new happened");

    fake.set_sources(with_player_windows([window(900, "Sample video")]));
    assert!(engine.recover());
    let back = info(&engine, overlay.id);
    assert_eq!(back.state, OverlayState::Live);
    assert_eq!(back.lost_reason, None);
    assert_eq!(back.config.source.target, CaptureTarget::window(900));
    assert_eq!(back.config.crop, Some(crop));
    assert_eq!(back.config.frame, overlay.config.frame);
    assert_eq!(engine.recovery_wanted(), None);
}

#[test]
fn a_source_that_is_back_waits_while_nothing_may_be_covered() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    engine.hold_sources(true);
    close_window(&mut engine, &fake, vec![]);
    fake.set_sources(with_player_windows([window(900, "Sample video")]));
    assert_eq!(engine.recovery_wanted(), None);
    assert!(!engine.recover());
    assert_eq!(info(&engine, overlay.id).state, OverlayState::SourceLost);

    engine.hold_sources(false);
    let reason = engine.recovery_wanted();
    assert!(reason.is_some());
    engine.hold_sources(false);
    assert_eq!(engine.recovery_wanted(), reason, "that is nothing new");
    assert!(engine.recover());
    assert_eq!(info(&engine, overlay.id).state, OverlayState::Live);

    // The user's own click does not wait.
    engine.hold_sources(true);
    end(
        &mut engine,
        &fake,
        CaptureTarget::window(900),
        SessionEndReason::SourceClosed,
    );
    let back = engine.reconnect_overlay(overlay.id).expect("it is there");
    assert_eq!(back.state, OverlayState::Live);
}

#[test]
fn another_window_of_the_application_is_not_taken_instead() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    close_window(&mut engine, &fake, vec![window(202, "Private video")]);
    assert!(!engine.recover());

    // The window that was open all along navigates to the same title.
    fake.set_sources(with_player_windows([window(202, "Sample video")]));
    assert!(!engine.recover());
    assert_eq!(engine.reconnect_overlay(overlay.id), Err(NOT_FOUND));
    // The system gives the old id to a new window of the application.
    fake.set_sources(with_player_windows([window(101, "Private video")]));
    assert!(!engine.recover());
    assert_eq!(engine.reconnect_overlay(overlay.id), Err(NOT_FOUND));
    assert_eq!(info(&engine, overlay.id).state, OverlayState::SourceLost);
    assert_eq!(fake.stats().sessions_started, 1);
}

#[test]
fn a_window_that_had_a_double_when_it_closed_is_left_to_the_user() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    close_window(&mut engine, &fake, vec![window(202, "Sample video")]);
    assert!(info(&engine, overlay.id).config.source.ambiguous);
    assert_eq!(engine.recovery_wanted(), None, "looking is pointless");

    // Even when only one is left later.
    fake.set_sources(with_player_windows([window(900, "Sample video")]));
    assert!(!engine.recover());
    assert_eq!(engine.reconnect_overlay(overlay.id), Err(NOT_FOUND));

    let candidates = engine.recovery_candidates(overlay.id).expect("candidates");
    assert_eq!(candidates[0].target, CaptureTarget::window(900));
    assert_eq!(candidates[0].likeness, Likeness::Same);
    assert_eq!(candidates.len(), 3);

    let back = engine
        .reconnect_overlay_to(overlay.id, candidates[0].target)
        .expect("reconnect");
    assert_eq!(back.state, OverlayState::Live);
    assert!(!back.config.source.ambiguous);
}

#[test]
fn a_double_out_of_sight_counts_too() {
    // The same document is open a second time on another virtual desktop.
    let elsewhere = |windows: Vec<WindowInfo>| SourceList {
        out_of_sight: vec![window(202, "Sample video")],
        ..with_player_windows(windows)
    };
    let (mut engine, fake) = setup();
    fake.set_sources(elsewhere(vec![window(101, "Sample video")]));
    let overlay = create(&mut engine, WINDOW);
    let layout = saved(&mut engine, &[overlay.id]);
    assert!(layout[0].source.ambiguous);

    fake.set_sources(elsewhere(vec![]));
    end(&mut engine, &fake, WINDOW, SessionEndReason::SourceClosed);
    assert!(info(&engine, overlay.id).config.source.ambiguous);
    // The user goes to that desktop, and the double is the only one there.
    fake.set_sources(with_player_windows([window(202, "Sample video")]));
    assert!(!engine.recover());

    // Out of sight, the right one is not taken either, but it is waited for.
    let mut engine = {
        let mut source = layout[0].clone();
        source.source.ambiguous = false;
        let (engine, fake_two, opened) = restore(vec![source], elsewhere(vec![]));
        assert_eq!(opened[0].state, OverlayState::SourceLost);
        fake_two.set_sources(with_player_windows([window(202, "Sample video")]));
        engine
    };
    assert!(engine.recover());
}

#[test]
fn a_monitor_with_a_twin_is_left_to_the_user() {
    let (mut engine, fake) = setup();
    let mut twins = sample_sources();
    twins.monitors[1].stable_key = twins.monitors[0].stable_key.clone();
    fake.set_sources(twins.clone());
    let overlay = create(&mut engine, MONITOR);
    twins.monitors.remove(0);
    fake.set_sources(twins);
    end(&mut engine, &fake, MONITOR, SessionEndReason::SourceClosed);

    assert!(!engine.recover(), "the twin shows something else");
    assert_eq!(info(&engine, overlay.id).state, OverlayState::SourceLost);
}

#[test]
fn a_window_that_closes_after_its_capture_died_is_not_mistaken_for_its_double() {
    let (mut engine, fake) = setup();
    let double = window(202, "Sample video");
    fake.set_sources(with_player_windows([
        window(101, "Sample video"),
        double.clone(),
    ]));
    let overlay = create(&mut engine, WINDOW);
    end(&mut engine, &fake, WINDOW, SessionEndReason::Failed);
    fake.set_sources(with_player_windows([double]));

    assert!(info(&engine, overlay.id).looks_for_source);
    assert!(
        engine.recover(),
        "it is given up, and the screens show that"
    );
    let lost = info(&engine, overlay.id);
    assert_eq!(lost.lost_reason, Some(SessionEndReason::SourceClosed));
    assert!(!lost.looks_for_source);
    assert_eq!(engine.recovery_wanted(), None);
    assert_eq!(engine.reconnect_overlay(overlay.id), Err(NOT_FOUND));
}

#[test]
fn a_part_of_a_window_never_comes_back_as_all_of_it() {
    let (mut engine, fake) = setup();
    let clock = Rect::new(1100, 600, 100, 40);
    let region = |crop| CreateOverlay {
        crop: Some(crop),
        ..CreateOverlay::of(WINDOW)
    };
    let picture = Rect::new(0, 0, 100, 20);
    let a = engine.create_overlay(&region(clock)).expect("create");
    let b = engine.create_overlay(&region(picture)).expect("create");
    end(&mut engine, &fake, WINDOW, SessionEndReason::Failed);

    // While it is minimized the system reports a small rectangle for it.
    let mut minimized = window(101, "Sample video");
    minimized.minimized = true;
    minimized.bounds = Rect::new(-32000, -32000, 160, 28);
    fake.set_sources(with_player_windows([minimized]));
    assert!(engine.recover(), "the other overlay's part is there");
    assert_eq!(info(&engine, b.id).config.crop, Some(picture));
    let waiting = info(&engine, a.id);
    assert_eq!(waiting.state, OverlayState::SourceLost);
    assert_eq!(waiting.config.crop, Some(clock));

    fake.set_sources(with_player_windows([window(101, "Sample video")]));
    assert!(engine.recover());
    let back = info(&engine, a.id);
    assert_eq!(back.state, OverlayState::Live);
    assert_eq!(back.config.crop, Some(clock));
}

#[test]
fn a_choice_for_one_overlay_does_not_uncover_a_window_in_another() {
    let (mut engine, fake) = setup();
    let whole = create(&mut engine, WINDOW);
    let clock = engine
        .create_overlay(&CreateOverlay {
            crop: Some(Rect::new(1100, 600, 100, 40)),
            ..CreateOverlay::of(WINDOW)
        })
        .expect("create");
    close_window(&mut engine, &fake, vec![]);
    let mut small = window(900, "Something else");
    small.bounds = Rect::new(0, 0, 640, 360);
    fake.set_sources(with_player_windows([small]));

    let target = CaptureTarget::window(900);
    engine
        .reconnect_overlay_to(whole.id, target)
        .expect("choose");
    assert_eq!(info(&engine, clock.id).state, OverlayState::SourceLost);
    // Asked for this overlay itself, the window is shown whole.
    let back = engine
        .reconnect_overlay_to(clock.id, target)
        .expect("choose");
    assert_eq!(back.config.crop, None);
}

#[test]
fn a_loss_nobody_could_look_at_counts_as_doubtful() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    fake.fail_next(FakeCall::ListSources, BackendError::Failed("busy".into()));
    close_window(&mut engine, &fake, vec![]);
    assert!(info(&engine, overlay.id).config.source.ambiguous);
}

#[test]
fn a_window_is_looked_for_by_the_title_it_had_last() {
    let (mut engine, fake) = setup();
    fake.set_sources(with_player_windows([window(101, "New tab")]));
    let overlay = create(&mut engine, WINDOW);
    // The user goes on to something else in it, and then closes it.
    fake.set_sources(with_player_windows([window(101, "Sample video")]));
    close_window(&mut engine, &fake, vec![]);
    let source = info(&engine, overlay.id).config.source;
    assert_eq!(source.label.reveal(), "Sample video");

    // A new window that is called what the old one was at first.
    fake.set_sources(with_player_windows([window(900, "New tab")]));
    assert!(!engine.recover());
    fake.set_sources(with_player_windows([
        window(900, "New tab"),
        window(901, "Sample video"),
    ]));
    assert!(engine.recover());
    let source = info(&engine, overlay.id).config.source;
    assert_eq!(source.target, CaptureTarget::window(901));
}

#[test]
fn an_old_doubt_ends_when_the_overlay_has_its_source_again() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    fake.set_sources(with_player_windows([
        window(101, "Sample video"),
        window(102, "Sample video"),
    ]));
    // The capture is restarted at once: the window itself was there.
    end(&mut engine, &fake, WINDOW, SessionEndReason::DeviceLost);
    let back = info(&engine, overlay.id);
    assert_eq!(back.state, OverlayState::Live);
    assert!(!back.config.source.ambiguous);

    // Later there is no double, so nothing is in doubt.
    fake.set_sources(with_player_windows([window(101, "Sample video")]));
    close_window(&mut engine, &fake, vec![]);
    fake.set_sources(with_player_windows([window(900, "Sample video")]));
    assert!(engine.recover());
}

#[test]
fn a_part_of_a_monitor_waits_for_the_resolution_it_was_chosen_at() {
    let (mut engine, fake) = setup();
    let crop = Rect::new(1000, 500, 800, 500);
    let overlay = engine
        .create_overlay(&CreateOverlay {
            crop: Some(crop),
            ..CreateOverlay::of(MONITOR)
        })
        .expect("create");
    // The capture dies while a game runs the monitor at a lower resolution.
    let mut low = sample_sources();
    low.monitors[0].bounds = Rect::new(0, 0, 1280, 720);
    fake.set_sources(low);
    end(&mut engine, &fake, MONITOR, SessionEndReason::Failed);
    assert!(!engine.recover(), "part of it is missing");

    fake.set_sources(sample_sources());
    assert!(engine.recover());
    let back = info(&engine, overlay.id);
    assert_eq!(back.state, OverlayState::Live);
    assert_eq!(back.config.crop, Some(crop));
}

#[test]
fn a_failed_attempt_that_finds_a_dead_capture_is_a_change() {
    let (mut engine, fake) = setup();
    let lost = create(&mut engine, MONITOR);
    end(&mut engine, &fake, MONITOR, SessionEndReason::Failed);
    let running = create(&mut engine, MONITOR);
    // That capture dies too, and the news has not arrived yet.
    let session = fake.session_for(MONITOR).expect("session").id;
    let _ = fake.end_session(session, SessionEndReason::Failed);
    fake.fail_next(FakeCall::StartSession, BackendError::Failed("busy".into()));
    assert!(engine.recover(), "the screens have to hear of it");
    for overlay in [lost, running] {
        assert_eq!(info(&engine, overlay.id).state, OverlayState::SourceLost);
    }
}

#[test]
fn a_part_of_a_source_of_another_size_is_left_to_the_user() {
    let crop = Rect::new(500, 300, 200, 200);
    let (mut engine, _fake) = setup();
    let region = |target| CreateOverlay {
        crop: Some(crop),
        ..CreateOverlay::of(target)
    };
    let screen = engine.create_overlay(&region(MONITOR)).expect("create");
    let part = engine.create_overlay(&region(WINDOW)).expect("create");
    let whole = create(&mut engine, WINDOW);
    let layout = saved(&mut engine, &[screen.id, part.id, whole.id]);

    // The monitor has twice the resolution now, and the window is larger.
    let mut sources = with_player_windows([WindowInfo {
        bounds: Rect::new(0, 0, 1600, 900),
        ..window(900, "Sample video")
    }]);
    sources.monitors[0].bounds = Rect::new(0, 0, 3840, 2160);
    let (mut engine, _fake, opened) = restore(layout, sources);
    assert_eq!(opened[0].state, OverlayState::SourceLost);
    assert_eq!(opened[1].state, OverlayState::SourceLost);
    assert_eq!(
        opened[2].state,
        OverlayState::Live,
        "all of it is all of it"
    );
    let back = engine
        .reconnect_overlay_to(opened[0].id, MONITOR)
        .expect("the user says so");
    assert_eq!(back.config.crop, Some(crop));
}

#[test]
fn a_part_at_the_edge_of_a_window_survives_a_few_pixels() {
    let slightly_smaller = |id| WindowInfo {
        bounds: Rect::new(0, 0, 1278, 719),
        ..window(id, "Sample video")
    };
    for by_hand in [false, true] {
        let (mut engine, fake) = setup();
        let overlay = engine
            .create_overlay(&CreateOverlay {
                crop: Some(Rect::new(1000, 600, 280, 120)),
                ..CreateOverlay::of(WINDOW)
            })
            .expect("create");
        close_window(&mut engine, &fake, vec![]);
        fake.set_sources(with_player_windows([slightly_smaller(900)]));
        if by_hand {
            let target = CaptureTarget::window(900);
            engine
                .reconnect_overlay_to(overlay.id, target)
                .expect("choose");
        } else {
            assert!(engine.recover());
        }
        assert_eq!(
            info(&engine, overlay.id).config.crop,
            Some(Rect::new(1000, 600, 280, 120)),
            "the window may be as large as before the next time"
        );
        // Its title changes, its capture dies, and it is still the same.
        let mut renamed = slightly_smaller(900);
        renamed.title = "Another video".into();
        fake.set_sources(with_player_windows([renamed]));
        end(
            &mut engine,
            &fake,
            CaptureTarget::window(900),
            SessionEndReason::Failed,
        );
        assert!(engine.recover());
    }
}

#[test]
fn a_part_that_a_smaller_window_cuts_off_does_not_keep_it_from_coming_back() {
    let (mut engine, fake) = setup();
    let strip = Rect::new(1180, 0, 100, 700);
    let overlay = engine
        .create_overlay(&CreateOverlay {
            crop: Some(strip),
            ..CreateOverlay::of(WINDOW)
        })
        .expect("create");
    let session = fake.session_for(WINDOW).expect("one session").id;
    let size = Size::new(1250, 720);
    engine.handle_event(BackendEvent::SourceResized { session, size });
    fake.set_sources(with_player_windows([WindowInfo {
        bounds: Rect::new(0, 0, 1250, 720),
        ..window(101, "Sample video")
    }]));
    end(&mut engine, &fake, WINDOW, SessionEndReason::Failed);
    assert!(engine.recover());
    assert_eq!(info(&engine, overlay.id).config.crop, Some(strip));

    // Narrower still, and picked by hand: the same window never shows more
    // than the part that was chosen.
    fake.set_sources(with_player_windows([WindowInfo {
        bounds: Rect::new(0, 0, 1215, 720),
        ..window(101, "Another title")
    }]));
    end(
        &mut engine,
        &fake,
        WINDOW,
        SessionEndReason::StoppedBySystem,
    );
    let back = engine
        .reconnect_overlay_to(overlay.id, WINDOW)
        .expect("choose");
    assert_eq!(back.config.crop, Some(strip));
}

#[test]
fn one_of_two_equal_monitors_is_waited_for_under_its_id() {
    let (mut engine, fake) = setup();
    let mut twins = sample_sources();
    twins.monitors[1].stable_key = twins.monitors[0].stable_key.clone();
    fake.set_sources(twins.clone());
    let overlay = create(&mut engine, OTHER_MONITOR);
    let mut asleep = twins.clone();
    asleep.monitors.remove(1);
    end(&mut engine, &fake, OTHER_MONITOR, SessionEndReason::Failed);
    assert!(info(&engine, overlay.id).config.source.ambiguous);
    fake.set_sources(asleep);
    assert!(!engine.recover());
    assert!(info(&engine, overlay.id).looks_for_source);
    assert!(!engine.recover());
    assert!(engine.recover(), "it is not waited for without end");
    assert!(!info(&engine, overlay.id).looks_for_source);
    assert_eq!(engine.recovery_wanted(), None);
    // The system tells when it is back.
    fake.set_sources(twins);
    engine.handle_event(BackendEvent::DesktopChanged);
    assert!(engine.recover());
    assert_eq!(info(&engine, overlay.id).state, OverlayState::Live);
}

#[test]
fn a_monitor_that_turns_out_to_have_a_twin_is_saved_without_its_key() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, OTHER_MONITOR);
    // The backend takes the key away once it has seen two with the same.
    let mut sources = sample_sources();
    sources.monitors[1].stable_key = String::new();
    fake.set_sources(sources);
    let layout = saved(&mut engine, &[overlay.id]);
    assert_eq!(layout[0].source.stable_key.reveal(), "");
    let (_engine, _fake, opened) = restore(layout, sample_sources());
    assert_eq!(opened[0].state, OverlayState::SourceLost);
    assert!(!opened[0].looks_for_source);
}

#[test]
fn a_monitor_comes_back_although_nothing_could_be_listed_when_it_went() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, OTHER_MONITOR);
    fake.fail_next(FakeCall::ListSources, BackendError::Failed("asleep".into()));
    end(
        &mut engine,
        &fake,
        OTHER_MONITOR,
        SessionEndReason::SourceClosed,
    );
    assert!(engine.recover());
    assert_eq!(info(&engine, overlay.id).state, OverlayState::Live);
}

#[test]
fn picking_a_minimized_window_does_not_uncover_the_rest_of_it() {
    let (mut engine, fake) = setup();
    let crop = Rect::new(100, 100, 400, 300);
    let overlay = engine
        .create_overlay(&CreateOverlay {
            crop: Some(crop),
            ..CreateOverlay::of(WINDOW)
        })
        .expect("create");
    let minimized = WindowInfo {
        minimized: true,
        bounds: Rect::new(-32000, -32000, 160, 28),
        ..window(101, "Sample video")
    };
    fake.set_sources(with_player_windows([minimized]));
    end(&mut engine, &fake, WINDOW, SessionEndReason::Failed);
    assert!(!engine.recover());
    let back = engine
        .reconnect_overlay_to(overlay.id, WINDOW)
        .expect("choose");
    assert_eq!(back.config.crop, Some(crop));
}

#[test]
fn a_window_that_hides_whose_it_is_keeps_its_description() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    // Like a store app that is minimized.
    fake.set_sources(with_player_windows([WindowInfo {
        app_key: "".into(),
        app_name: "".into(),
        minimized: true,
        bounds: Rect::new(-32000, -32000, 160, 28),
        ..window(101, "Sample video")
    }]));
    let layout = saved(&mut engine, &[overlay.id]);
    assert_eq!(
        layout[0].source.stable_key,
        overlay.config.source.stable_key
    );
    assert_eq!(layout[0].source.app_name, overlay.config.source.app_name);
    assert_eq!(layout[0].source.size, Some(Size::new(1280, 720)));

    let (_engine, _fake, opened) = restore(layout, sample_sources());
    assert_eq!(opened[0].state, OverlayState::Live);
}

#[test]
fn a_monitor_comes_back_under_another_id() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, OTHER_MONITOR);
    let mut unplugged = sample_sources();
    let mut other = unplugged.monitors.remove(1);
    fake.set_sources(unplugged.clone());
    end(
        &mut engine,
        &fake,
        OTHER_MONITOR,
        SessionEndReason::SourceClosed,
    );
    assert!(!engine.recover());

    // Another monitor in its place is not it.
    let stranger = MonitorInfo {
        stable_key: "another-monitor".into(),
        ..other.clone()
    };
    unplugged.monitors.push(stranger);
    fake.set_sources(unplugged.clone());
    assert!(!engine.recover());

    other.id = 77;
    unplugged.monitors.push(other);
    fake.set_sources(unplugged);
    assert!(engine.recover());
    let back = info(&engine, overlay.id);
    assert_eq!(back.config.source.target, CaptureTarget::monitor(77));
    assert_eq!(back.state, OverlayState::Live);
}

#[test]
fn a_frozen_overlay_keeps_its_last_picture() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    engine
        .update_overlay(overlay.id, &frozen(true))
        .expect("freeze");
    close_window(&mut engine, &fake, vec![]);
    fake.set_sources(with_player_windows([window(900, "Sample video")]));
    assert_eq!(engine.recovery_wanted(), None);
    assert!(!engine.recover());
    assert!(info(&engine, overlay.id).frozen);

    // Until the user lets it go on.
    engine
        .update_overlay(overlay.id, &frozen(false))
        .expect("unfreeze");
    assert!(engine.recovery_wanted().is_some());
    assert!(engine.recover());
    assert_eq!(info(&engine, overlay.id).state, OverlayState::Live);
}

#[test]
fn a_hidden_overlay_gets_its_source_back_and_stays_hidden() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    let hide = OverlayPatch {
        visible: Some(false),
        ..Default::default()
    };
    engine.update_overlay(overlay.id, &hide).expect("hide");
    close_window(&mut engine, &fake, vec![]);
    fake.set_sources(with_player_windows([window(900, "Sample video")]));
    assert!(engine.recover());
    assert_eq!(info(&engine, overlay.id).state, OverlayState::Hidden);
    assert!(!fake.surface(overlay.id).expect("surface").spec.visible);
}

#[test]
fn a_capture_the_system_ended_is_only_restarted_by_the_user() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    end(
        &mut engine,
        &fake,
        WINDOW,
        SessionEndReason::StoppedBySystem,
    );
    assert_eq!(engine.recovery_wanted(), None);
    assert!(!engine.recover());

    // Its title has changed since. It is still the same window.
    fake.set_sources(with_player_windows([window(101, "Sample video, part 2")]));
    let back = engine.reconnect_overlay(overlay.id).expect("reconnect");
    assert_eq!(back.state, OverlayState::Live);
}

#[test]
fn a_capture_that_keeps_failing_is_not_restarted_forever() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    end(&mut engine, &fake, WINDOW, SessionEndReason::Failed);
    fake.refuse(WINDOW);
    let mut attempts = 0;
    while engine.recovery_wanted().is_some() {
        assert!(info(&engine, overlay.id).looks_for_source);
        // That it has given up is something the screens show.
        assert_eq!(engine.recover(), attempts == 2);
        attempts += 1;
        assert!(attempts < 10, "it never gives up");
    }
    assert_eq!(attempts, 3);
    assert!(!info(&engine, overlay.id).looks_for_source);

    // A changed desktop is worth another try.
    engine.handle_event(BackendEvent::DesktopChanged);
    assert!(engine.recovery_wanted().is_some());
    assert!(engine.recover(), "it is looked for again");
    assert!(info(&engine, overlay.id).looks_for_source);
    assert!(engine.recovery_wanted().is_some());
    assert_eq!(info(&engine, overlay.id).state, OverlayState::SourceLost);
}

#[test]
fn a_capture_that_dies_right_after_every_restart_ends_too() {
    let (mut engine, fake) = setup();
    create(&mut engine, WINDOW);
    end(&mut engine, &fake, WINDOW, SessionEndReason::Failed);
    let mut restarts = 0;
    while engine.recover() {
        end(&mut engine, &fake, WINDOW, SessionEndReason::Failed);
        restarts += 1;
        assert!(restarts < 10, "it never gives up");
    }
}

#[test]
fn overlays_of_one_source_come_back_together_on_one_capture() {
    let (mut engine, fake) = setup();
    let a = create(&mut engine, WINDOW);
    let b = create(&mut engine, WINDOW);
    close_window(&mut engine, &fake, vec![]);
    fake.set_sources(with_player_windows([window(900, "Sample video")]));
    assert!(engine.recover());
    let shared = fake
        .session_for(CaptureTarget::window(900))
        .expect("one capture");
    assert_eq!(shared.connected, vec![a.id, b.id]);
    assert_eq!(fake.stats().sessions_started, 2);
}

// ------------------------------------------------------ the user's choice

#[test]
fn the_users_choice_also_reaches_the_other_overlays_of_that_source() {
    let (mut engine, fake) = setup();
    let region = |crop| CreateOverlay {
        crop: Some(crop),
        ..CreateOverlay::of(WINDOW)
    };
    let picture = Rect::new(0, 0, 800, 450);
    let clock = Rect::new(1100, 600, 100, 40);
    let a = engine.create_overlay(&region(picture)).expect("create");
    let b = engine.create_overlay(&region(clock)).expect("create");
    let other = create(&mut engine, CaptureTarget::window(102));
    close_window(&mut engine, &fake, vec![]);
    fake.set_sources(with_player_windows([window(900, "Sample video, part 2")]));
    assert!(!engine.recover());

    let target = CaptureTarget::window(900);
    let back = engine.reconnect_overlay_to(a.id, target).expect("choose");
    assert_eq!(back.config.crop, Some(picture));
    let companion = info(&engine, b.id);
    assert_eq!(companion.state, OverlayState::Live);
    assert_eq!(companion.config.source.target, target);
    assert_eq!(companion.config.crop, Some(clock));
    assert_eq!(info(&engine, other.id), other);
}

#[test]
fn overlays_of_doubles_do_not_follow_each_other() {
    let (mut engine, fake) = setup();
    fake.set_sources(with_player_windows([
        window(101, "Untitled"),
        window(202, "Untitled"),
    ]));
    let a = create(&mut engine, WINDOW);
    let b = create(&mut engine, CaptureTarget::window(202));
    let ids = [a.id, b.id];
    let configs = saved(&mut engine, &ids);
    assert!(configs.iter().all(|config| config.source.ambiguous));

    let (mut engine, _, opened) = restore(
        configs,
        with_player_windows([window(901, "Untitled"), window(902, "Untitled")]),
    );
    engine
        .reconnect_overlay_to(opened[0].id, CaptureTarget::window(901))
        .expect("choose");
    assert_eq!(info(&engine, opened[1].id).state, OverlayState::SourceLost);
}

#[test]
fn a_choice_that_comes_too_late_changes_nothing() {
    let (mut engine, _fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    let same = engine
        .reconnect_overlay_to(overlay.id, MONITOR)
        .expect("no-op");
    assert_eq!(same, overlay);
    assert_eq!(
        engine.reconnect_overlay_to(OverlayId(9), MONITOR),
        Err(EngineError::NotFound(OverlayId(9)))
    );
    assert_eq!(
        engine.recovery_candidates(OverlayId(9)),
        Err(EngineError::NotFound(OverlayId(9)))
    );
}

#[test]
fn a_choice_that_fails_leaves_the_overlay_lost() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    close_window(&mut engine, &fake, vec![window(900, "Other video")]);
    let target = CaptureTarget::window(900);
    fake.refuse(target);
    assert_eq!(
        engine.reconnect_overlay_to(overlay.id, target),
        Err(EngineError::Backend(BackendError::SourceRefused))
    );
    assert_eq!(
        engine.reconnect_overlay_to(overlay.id, CaptureTarget::window(5)),
        Err(NOT_FOUND)
    );
    let lost = info(&engine, overlay.id);
    assert_eq!(lost.state, OverlayState::SourceLost);
    assert_eq!(lost.config.source.label, overlay.config.source.label);
}

// ------------------------------------------------------- saved overlays

#[test]
fn saved_overlays_find_their_sources_in_a_new_run() {
    let (mut engine, _fake) = setup();
    let region = engine
        .create_overlay(&CreateOverlay {
            crop: Some(Rect::new(10, 20, 300, 200)),
            name: Some("Clock".into()),
            sensitive: Some(true),
            ..CreateOverlay::of(OTHER_MONITOR)
        })
        .expect("create");
    let video = create(&mut engine, WINDOW);
    let configs = saved(&mut engine, &[video.id, region.id]);
    assert_eq!(configs[0].source.target, CaptureTarget::window(0));
    assert_eq!(configs[1].source.target, CaptureTarget::monitor(0));

    // Every id is a different one now.
    let mut sources = with_player_windows([window(900, "Sample video")]);
    sources.monitors[0].id = 12;
    sources.monitors[1].id = 11;
    let (_engine, fake, opened) = restore(configs, sources);
    assert_eq!(opened[0].state, OverlayState::Live);
    assert_eq!(opened[0].config.source.target, CaptureTarget::window(900));
    assert_eq!(opened[1].config.source.target, CaptureTarget::monitor(11));
    assert_eq!(opened[1].config.crop, region.config.crop);
    assert_eq!(opened[1].config.name, "Clock");
    assert_eq!(opened[1].config.frame, region.config.frame);
    for overlay in &opened {
        let surface = fake.surface(overlay.id).expect("surface");
        assert!(surface.spec.visible && surface.session.is_some());
    }
}

#[test]
fn a_saved_overlay_without_its_source_waits_off_the_screen() {
    let (mut engine, _fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    let configs = saved(&mut engine, &[overlay.id]);

    let (mut engine, fake, opened) = restore(configs, with_player_windows([]));
    let id = opened[0].id;
    assert_eq!(opened[0].state, OverlayState::SourceLost);
    assert_eq!(opened[0].lost_reason, Some(SessionEndReason::NotRestored));
    assert!(opened[0].config.visible, "the user's wish is kept");
    let shown = |fake: &FakeHandle| fake.surface(id).expect("surface").spec.visible;
    assert!(!shown(&fake), "an empty window would only be in the way");
    // Nothing the user does to it brings an empty window up.
    let patch = OverlayPatch {
        visible: Some(true),
        opacity_percent: Some(50),
        frozen: Some(true),
        ..Default::default()
    };
    let patched = engine.update_overlay(id, &patch).expect("update");
    assert!(!shown(&fake) && !patched.frozen);
    engine.set_privacy_mode(true);
    engine.set_privacy_mode(false);
    assert!(!shown(&fake));

    fake.set_sources(with_player_windows([window(900, "Sample video")]));
    assert!(engine.recover());
    let back = info(&engine, id);
    assert_eq!(back.state, OverlayState::Live);
    assert_eq!(back.config.opacity_percent, 50);
    assert!(shown(&fake));
}

#[test]
fn a_sensitive_window_is_never_restored_on_a_guess() {
    let (mut engine, _fake) = setup();
    let overlay = engine
        .create_overlay(&CreateOverlay {
            sensitive: Some(true),
            ..CreateOverlay::of(WINDOW)
        })
        .expect("create");
    let configs = saved(&mut engine, &[overlay.id]);
    let sources = with_player_windows([window(900, "(1) Sample video")]);
    let (mut engine, _fake, opened) = restore(configs, sources);
    assert_eq!(opened[0].state, OverlayState::SourceLost);
    // It is the first thing offered, though.
    let candidates = engine
        .recovery_candidates(opened[0].id)
        .expect("candidates");
    assert_eq!(candidates[0].target, CaptureTarget::window(900));
}

#[test]
fn privacy_mode_holds_for_restored_overlays() {
    let (mut engine, _fake) = setup();
    let overlay = engine
        .create_overlay(&CreateOverlay {
            sensitive: Some(true),
            ..CreateOverlay::of(WINDOW)
        })
        .expect("create");
    let configs = saved(&mut engine, &[overlay.id]);

    let (mut engine, fake) = setup();
    engine.set_privacy_mode(true);
    let opened = engine
        .restore_overlays(configs, &[])
        .remove(0)
        .expect("restore");
    assert_eq!(opened.state, OverlayState::Hidden);
    assert!(opened.hidden_by_privacy_mode);
    assert!(!fake.surface(opened.id).expect("surface").spec.visible);
}

#[test]
fn overlays_open_even_when_nothing_can_be_listed() {
    let (mut engine, _fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    let configs = saved(&mut engine, &[overlay.id]);

    let (mut engine, fake) = setup();
    fake.set_permission(PermissionState::Denied);
    let opened = engine
        .restore_overlays(configs, &[])
        .remove(0)
        .expect("restore");
    assert_eq!(opened.state, OverlayState::SourceLost);
    fake.set_permission(PermissionState::Granted);
    assert!(engine.recovery_wanted().is_some());
    assert!(engine.recover());
    assert_eq!(info(&engine, opened.id).state, OverlayState::Live);
}

#[test]
fn a_saved_overlay_that_cannot_be_used_does_not_stop_the_others() {
    let (mut engine, _fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    let good = saved(&mut engine, &[overlay.id]).remove(0);
    let bad = OverlayConfig {
        opacity_percent: 0,
        ..good.clone()
    };
    let (mut engine, fake) = setup();
    let mut results = engine.restore_overlays(vec![bad, good], &[]).into_iter();
    assert_eq!(
        results.next(),
        Some(Err(EngineError::Invalid(ConfigError::OpacityOutOfRange)))
    );
    assert!(matches!(results.next(), Some(Ok(_))));
    assert_eq!(fake.stats().live_surfaces, 1);
    engine.close_all();
    assert_eq!(fake.stats().live_surfaces, 0);
    assert_eq!(fake.stats().live_sessions, 0);
}

#[test]
fn saving_describes_a_source_as_it_is_now() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    let gone = create(&mut engine, CaptureTarget::window(102));
    let mut sources = with_player_windows([window(101, "Sample video, part 2")]);
    sources.windows.retain(|window| window.id != 102);
    fake.set_sources(sources);
    end(
        &mut engine,
        &fake,
        CaptureTarget::window(102),
        SessionEndReason::SourceClosed,
    );
    let configs = saved(&mut engine, &[overlay.id, gone.id]);
    assert_eq!(configs[0].source.label.reveal(), "Sample video, part 2");
    assert_eq!(configs[1].source.label, gone.config.source.label);
    assert!(!configs[0].source.ambiguous && !configs[1].source.ambiguous);
    assert_eq!(
        engine.describe_for_saving(&[OverlayId(9)]),
        Err(EngineError::NotFound(OverlayId(9)))
    );
}

// ------------------------------------------------------ a changed desktop

fn desktop(monitors: &[(u64, Rect)]) -> Option<DesktopLayout> {
    Some(DesktopLayout::from_pixels(
        monitors
            .iter()
            .map(|(id, bounds)| (*id, *bounds, *bounds, 100, *id == 1)),
    ))
}

const LEFT: Rect = Rect::new(0, 0, 1920, 1080);
const RIGHT: Rect = Rect::new(1920, 0, 1920, 1080);

/// Two monitors and an overlay on the right one.
fn on_the_right() -> (Engine<FakeBackend>, FakeHandle, OverlayInfo) {
    let (mut engine, fake) = setup();
    fake.set_desktop_layout(desktop(&[(1, LEFT), (2, RIGHT)]));
    let overlay = engine
        .create_overlay(&CreateOverlay {
            frame: Some(Rect::new(3000, 200, 400, 300)),
            ..CreateOverlay::of(WINDOW)
        })
        .expect("create");
    (engine, fake, overlay)
}

fn desktop_becomes(
    engine: &mut Engine<FakeBackend>,
    fake: &FakeHandle,
    monitors: &[(u64, Rect)],
) -> bool {
    fake.set_desktop_layout(desktop(monitors));
    assert!(!engine.handle_event(BackendEvent::DesktopChanged));
    assert!(engine.recovery_wanted().is_some());
    let changed = engine.recover();
    assert_eq!(engine.recovery_wanted(), None);
    changed
}

#[test]
fn interactive_mode_outlasts_a_moved_overlay_but_not_a_lost_source() {
    let (mut engine, fake, overlay) = on_the_right();
    let on = OverlayPatch {
        interactive: Some(true),
        ..Default::default()
    };
    assert!(
        engine
            .update_overlay(overlay.id, &on)
            .expect("on")
            .interactive
    );
    assert!(desktop_becomes(&mut engine, &fake, &[(1, LEFT)]));
    assert!(info(&engine, overlay.id).interactive);
    let surface = fake.surface(overlay.id).expect("surface");
    assert!(surface.spec.interactive);

    // The user did not say it of the window that comes back.
    end(&mut engine, &fake, WINDOW, SessionEndReason::Failed);
    assert!(engine.recover());
    let back = info(&engine, overlay.id);
    assert_eq!((back.state, back.interactive), (OverlayState::Live, false));
    let surface = fake.surface(overlay.id).expect("surface");
    assert!(!surface.spec.interactive);
}

#[test]
fn an_overlay_follows_its_monitor_away_and_back() {
    let (mut engine, fake, overlay) = on_the_right();
    let frame = |engine: &Engine<FakeBackend>| info(engine, overlay.id).config.frame;

    assert!(desktop_becomes(&mut engine, &fake, &[(1, LEFT)]));
    assert_eq!(frame(&engine), Rect::new(1520, 200, 400, 300));
    let surface = fake.surface(overlay.id).expect("surface");
    assert_eq!(surface.spec.frame, frame(&engine));

    // No monitor at all, as with a closed lid, is nowhere to go.
    assert!(!desktop_becomes(&mut engine, &fake, &[]));
    assert_eq!(frame(&engine), Rect::new(1520, 200, 400, 300));

    assert!(desktop_becomes(
        &mut engine,
        &fake,
        &[(1, LEFT), (2, RIGHT)]
    ));
    assert_eq!(frame(&engine), overlay.config.frame);
    assert!(!desktop_becomes(
        &mut engine,
        &fake,
        &[(1, LEFT), (2, RIGHT)]
    ));
}

#[test]
fn a_layout_saved_while_a_monitor_is_away_keeps_the_places_on_it() {
    let (mut engine, fake, overlay) = on_the_right();
    desktop_becomes(&mut engine, &fake, &[(1, LEFT)]);
    let moved = info(&engine, overlay.id).config.frame;
    assert_ne!(moved, overlay.config.frame);

    let layout = saved(&mut engine, &[overlay.id]);
    assert_eq!(layout[0].frame, overlay.config.frame);
    assert_eq!(info(&engine, overlay.id).config.frame, moved);
}

#[test]
fn an_overlay_the_user_moved_in_the_meantime_stays() {
    let moved = Rect::new(50, 60, 400, 300);
    for by_hand in [true, false] {
        let (mut engine, fake, overlay) = on_the_right();
        assert!(desktop_becomes(&mut engine, &fake, &[(1, LEFT)]));
        if by_hand {
            engine.handle_event(BackendEvent::SurfaceMoved {
                overlay: overlay.id,
                frame: moved,
            });
        } else {
            let patch = OverlayPatch {
                frame: Some(moved),
                ..Default::default()
            };
            engine.update_overlay(overlay.id, &patch).expect("move");
        }
        assert!(!desktop_becomes(
            &mut engine,
            &fake,
            &[(1, LEFT), (2, RIGHT)]
        ));
        assert_eq!(info(&engine, overlay.id).config.frame, moved);
    }
}

#[test]
fn a_layout_made_for_a_missing_monitor_opens_within_reach() {
    let (mut engine, _fake, overlay) = on_the_right();
    let configs = saved(&mut engine, &[overlay.id]);

    let (mut engine, fake) = setup();
    fake.set_desktop_layout(desktop(&[(1, LEFT)]));
    let opened = engine
        .restore_overlays(configs, &[])
        .remove(0)
        .expect("restore");
    assert_eq!(opened.config.frame, Rect::new(1520, 200, 400, 300));
    // The monitor is plugged in after all.
    assert!(desktop_becomes(
        &mut engine,
        &fake,
        &[(1, LEFT), (2, RIGHT)]
    ));
    assert_eq!(info(&engine, opened.id).config.frame, overlay.config.frame);
}

#[test]
fn a_new_resolution_limits_a_crop_to_what_is_left() {
    let area = Rect::new(1000, 400, 500, 500);
    let small = Size::new(1280, 720);
    for changes_while_live in [true, false] {
        let (mut engine, fake) = setup();
        let overlay = engine
            .create_overlay(&CreateOverlay {
                crop: Some(area),
                ..CreateOverlay::of(MONITOR)
            })
            .expect("create");
        if changes_while_live {
            // The capture goes on; the backend limits what it draws to each
            // frame.
            let session = fake.session_for(MONITOR).expect("session").id;
            assert!(engine.handle_event(BackendEvent::SourceResized {
                session,
                size: small,
            }));
            assert_eq!(info(&engine, overlay.id).state, OverlayState::Live);
        }
        // It ends, and the part that was chosen does not exist any more.
        let mut sources = sample_sources();
        sources.monitors.remove(0);
        fake.set_sources(sources);
        end(&mut engine, &fake, MONITOR, SessionEndReason::SourceClosed);
        let mut sources = sample_sources();
        sources.monitors[0].bounds = Rect::new(0, 0, small.width, small.height);
        sources.monitors[0].id = 5;
        fake.set_sources(sources);
        if changes_while_live {
            // What can be seen now is what could be seen last, and the rest
            // is there again when the old resolution is.
            assert!(engine.recover());
            assert_eq!(info(&engine, overlay.id).config.crop, Some(area));
        } else {
            assert!(!engine.recover(), "showing another part would be a guess");
            let back = engine
                .reconnect_overlay_to(overlay.id, CaptureTarget::monitor(5))
                .expect("the user says so");
            assert_eq!(back.config.crop, Some(Rect::new(1000, 400, 280, 320)));
        }
    }
}

const TASKBAR: u32 = 40;

/// Both monitors with a taskbar at the bottom.
fn with_taskbars(monitors: &[(u64, Rect)]) -> Option<DesktopLayout> {
    Some(DesktopLayout::from_pixels(monitors.iter().map(
        |(id, bounds)| {
            let free = Rect::new(bounds.x, bounds.y, bounds.width, bounds.height - TASKBAR);
            (*id, *bounds, free, 100, *id == 1)
        },
    )))
}

#[test]
fn an_overlay_the_user_tucked_away_stays_there() {
    // Over the taskbar, and with only a strip left at the edge.
    for place in [
        Rect::new(100, 1042, 300, 36),
        Rect::new(-370, 300, 400, 300),
    ] {
        let (mut engine, fake, overlay) = on_the_right();
        fake.set_desktop_layout(with_taskbars(&[(1, LEFT), (2, RIGHT)]));
        engine.handle_event(BackendEvent::DesktopChanged);
        assert!(!engine.recover());
        engine.handle_event(BackendEvent::SurfaceMoved {
            overlay: overlay.id,
            frame: place,
        });
        let mut wake = |monitors: &[(u64, Rect)]| {
            fake.set_desktop_layout(with_taskbars(monitors));
            engine.handle_event(BackendEvent::DesktopChanged);
            let moved = engine.recover();
            (moved, info(&engine, overlay.id).config.frame)
        };
        // The computer wakes up, and then the other monitor is unplugged.
        assert_eq!(wake(&[(1, LEFT), (2, RIGHT)]), (false, place));
        assert_eq!(wake(&[(1, LEFT)]), (false, place));

        // It opens there again too.
        let configs = saved(&mut engine, &[overlay.id]);
        let (mut engine, fake) = setup();
        fake.set_desktop_layout(with_taskbars(&[(1, LEFT)]));
        let opened = engine
            .restore_overlays(configs, &[])
            .remove(0)
            .expect("restore");
        assert_eq!(opened.config.frame, place);
        // Asked to bring everything on screen, the engine does.
        assert!(engine.bring_on_screen().expect("bring"));
        assert_ne!(info(&engine, opened.id).config.frame, place);
    }
}

#[test]
fn a_place_that_was_fine_when_it_was_saved_opens_within_reach() {
    let (mut engine, _fake, overlay) = on_the_right();
    engine.handle_event(BackendEvent::SurfaceMoved {
        overlay: overlay.id,
        frame: Rect::new(1250, 100, 400, 300),
    });
    let configs = saved(&mut engine, &[overlay.id]);

    let (mut engine, fake) = setup();
    fake.set_desktop_layout(desktop(&[(1, Rect::new(0, 0, 1280, 720))]));
    let opened = engine
        .restore_overlays(configs, &[])
        .remove(0)
        .expect("restore");
    assert_eq!(opened.config.frame, Rect::new(880, 100, 400, 300));
}

#[test]
fn an_overlay_that_could_not_be_moved_is_moved_later() {
    let (mut engine, fake, overlay) = on_the_right();
    let busy = || BackendError::Failed("busy".into());
    fake.set_desktop_layout(desktop(&[(1, LEFT)]));
    engine.handle_event(BackendEvent::DesktopChanged);
    fake.fail_next(FakeCall::Apply, busy());
    assert!(!engine.recover());
    assert_eq!(info(&engine, overlay.id).config.frame, overlay.config.frame);
    assert!(engine.recovery_wanted().is_some());
    assert!(engine.recover());
    assert_eq!(
        info(&engine, overlay.id).config.frame,
        Rect::new(1520, 200, 400, 300)
    );
    assert_eq!(engine.recovery_wanted(), None);

    // A window that never moves is not asked forever.
    engine.handle_event(BackendEvent::DesktopChanged);
    fake.set_desktop_layout(desktop(&[(1, LEFT), (2, RIGHT)]));
    let mut tries = 0;
    while engine.recovery_wanted().is_some() {
        fake.fail_next(FakeCall::Apply, busy());
        engine.recover();
        tries += 1;
        assert!(tries < 10, "it goes on and on");
    }
}

#[test]
fn an_overlay_pushed_aside_by_a_new_resolution_comes_within_reach() {
    let (mut engine, fake, overlay) = on_the_right();
    engine.handle_event(BackendEvent::SurfaceMoved {
        overlay: overlay.id,
        frame: Rect::new(1250, 100, 400, 300),
    });
    // Only a strip of 30 pixels would be left, which nobody asked for.
    let small = Rect::new(0, 0, 1280, 720);
    assert!(desktop_becomes(&mut engine, &fake, &[(1, small)]));
    assert_eq!(
        info(&engine, overlay.id).config.frame,
        Rect::new(880, 100, 400, 300)
    );
}

#[test]
fn a_layout_saved_before_a_change_was_reported_does_not_hide_the_change() {
    let (mut engine, fake, overlay) = on_the_right();
    engine.handle_event(BackendEvent::SurfaceMoved {
        overlay: overlay.id,
        frame: Rect::new(1250, 100, 400, 300),
    });
    // The system has changed the resolution and nobody has said so yet.
    let small = [(1, Rect::new(0, 0, 1280, 720))];
    fake.set_desktop_layout(desktop(&small));
    assert!(!saved(&mut engine, &[overlay.id])[0].tucked);
    engine.bring_on_screen().expect("bring");
    engine.handle_event(BackendEvent::SurfaceMoved {
        overlay: overlay.id,
        frame: Rect::new(1250, 100, 400, 300),
    });
    assert!(desktop_becomes(&mut engine, &fake, &small));
    assert_eq!(
        info(&engine, overlay.id).config.frame,
        Rect::new(880, 100, 400, 300)
    );
}

#[test]
fn a_monitor_that_came_while_there_was_no_overlay_is_known() {
    let (mut engine, fake) = setup();
    fake.set_desktop_layout(desktop(&[(1, LEFT)]));
    let first = create(&mut engine, WINDOW);
    engine.close_overlay(first.id).expect("close");
    // Nobody reports this: there is no overlay window to be told.
    fake.set_desktop_layout(desktop(&[(1, LEFT), (2, RIGHT)]));
    let overlay = engine
        .create_overlay(&CreateOverlay {
            frame: Some(Rect::new(2500, 300, 400, 300)),
            ..CreateOverlay::of(WINDOW)
        })
        .expect("create");
    assert!(!saved(&mut engine, &[overlay.id])[0].tucked);
}

// ----------------------------------------------------- the free version

#[test]
fn the_free_version_opens_no_more_than_it_includes() {
    let (mut engine, _fake) = setup();
    let ids: Vec<OverlayId> = [WINDOW, CaptureTarget::window(102), MONITOR]
        .into_iter()
        .map(|target| create(&mut engine, target).id)
        .collect();
    let configs = saved(&mut engine, &ids);

    for tier in [Tier::Free, Tier::Pro] {
        let (mut engine, _fake) = setup();
        engine.set_plan(tier.capabilities());
        let old = create(&mut engine, WINDOW).id;
        let opened = |engine: &mut Engine<FakeBackend>, replaced: &[OverlayId]| -> Vec<bool> {
            let results = engine.restore_overlays(configs.clone(), replaced);
            results.iter().map(Result::is_ok).collect()
        };
        if tier == Tier::Pro {
            assert_eq!(opened(&mut engine, &[]), [true, true, true]);
            continue;
        }
        assert_eq!(opened(&mut engine, &[]), [false, false, false]);
        assert_eq!(opened(&mut engine, &[old]), [true, false, false]);
        engine.close_all();
        let monitor = engine
            .restore_overlays([configs[2].clone()], &[])
            .remove(0)
            .expect_err("a whole monitor");
        assert!(matches!(monitor, EngineError::NeedsPro(_)));
    }
}

#[test]
fn without_a_license_a_lost_overlay_returns_to_its_own_monitor_only() {
    let unplug = |engine: &mut Engine<FakeBackend>, fake: &FakeHandle| {
        let mut sources = sample_sources();
        let mut monitor = sources.monitors.remove(1);
        fake.set_sources(sources.clone());
        end(engine, fake, OTHER_MONITOR, SessionEndReason::SourceClosed);
        monitor.id = 77;
        sources.monitors.push(monitor);
        sources
    };
    for tier in [Tier::Free, Tier::Pro] {
        let (mut engine, fake) = setup();
        // Made with Pro, before the license was removed.
        let overlay = create(&mut engine, OTHER_MONITOR);
        engine.set_plan(tier.capabilities());
        let with_monitor = unplug(&mut engine, &fake);

        let other = engine.reconnect_overlay_to(overlay.id, MONITOR);
        if tier == Tier::Pro {
            other.expect("any monitor");
            continue;
        }
        let refused = other.expect_err("another whole monitor");
        assert!(matches!(refused, EngineError::NeedsPro(_)));
        assert_eq!(info(&engine, overlay.id).state, OverlayState::SourceLost);
        fake.set_sources(with_monitor);
        assert!(engine.recover());
        assert_eq!(info(&engine, overlay.id).state, OverlayState::Live);
    }
}
