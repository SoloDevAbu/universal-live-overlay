//! The engine against the fake backend: sharing, lifecycle, pacing, pooling
//! and every error path, without an operating system.

use std::time::Duration;

use ulo_core::controls::OverlayControl;
use ulo_core::desktop::DesktopLayout;
use ulo_core::engine::fake::{FakeBackend, FakeCall, FakeHandle, FakeStats, sample_sources};
use ulo_core::engine::{
    BackendError, BackendEvent, CaptureTarget, Color, ConfigError, CreateOverlay, Engine,
    EngineError, EngineSettings, EngineStats, OverlayId, OverlayInfo, OverlayPatch, OverlayState,
    OverlayStyle, PermissionState, SessionEndReason, SessionId,
};
use ulo_core::forward::InputRefusal;
use ulo_core::plan::{Feature, NeedsPro, Tier};
use ulo_core::view::{ContentFit, ViewSpec};
use ulo_core::{Rect, RefreshRate, Size};

const MONITOR: CaptureTarget = CaptureTarget::monitor(1);
const OTHER_MONITOR: CaptureTarget = CaptureTarget::monitor(2);
const WINDOW: CaptureTarget = CaptureTarget::window(101);
const SECOND: Duration = Duration::from_secs(1);
/// Time between two frames of a source that changes 60 times a second.
const SOURCE_60: Duration = Duration::from_micros(16_667);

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

fn patch(engine: &mut Engine<FakeBackend>, id: OverlayId, patch: OverlayPatch) -> OverlayInfo {
    engine.update_overlay(id, &patch).expect("update overlay")
}

fn hide() -> OverlayPatch {
    OverlayPatch {
        visible: Some(false),
        ..Default::default()
    }
}

fn show() -> OverlayPatch {
    OverlayPatch {
        visible: Some(true),
        ..Default::default()
    }
}

fn freeze(frozen: bool) -> OverlayPatch {
    OverlayPatch {
        frozen: Some(frozen),
        ..Default::default()
    }
}

fn rate(rate: RefreshRate) -> OverlayPatch {
    OverlayPatch {
        refresh_rate: Some(rate),
        ..Default::default()
    }
}

fn retarget(target: CaptureTarget) -> OverlayPatch {
    OverlayPatch {
        target: Some(target),
        ..Default::default()
    }
}

fn session_of(fake: &FakeHandle, target: CaptureTarget) -> SessionId {
    fake.session_for(target).expect("one session").id
}

fn demand(fake: &FakeHandle, target: CaptureTarget) -> Option<RefreshRate> {
    fake.session_for(target).expect("one session").tuning.demand
}

fn presented(fake: &FakeHandle, id: OverlayId) -> u64 {
    fake.surface(id).expect("surface").frames_presented
}

fn nothing_left(engine: &Engine<FakeBackend>, fake: &FakeHandle) {
    assert_eq!(
        engine.stats(),
        EngineStats {
            overlays: 0,
            sessions: 0
        }
    );
    let stats = fake.stats();
    assert_eq!(stats.live_sessions, 0, "a capture session was left running");
    assert_eq!(stats.live_surfaces, 0, "an overlay window was left open");
}

// ---------------------------------------------------------------- creating

#[test]
fn a_new_overlay_is_live_and_shows_its_source() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, MONITOR);

    assert_eq!(overlay.state, OverlayState::Live);
    assert!(!overlay.frozen);
    assert_eq!(overlay.source_size, Some(Size::new(1920, 1080)));
    assert_eq!(overlay.lost_reason, None);
    assert_eq!(overlay.config.source.target, MONITOR);
    assert_eq!(overlay.config.refresh_rate, RefreshRate::Fps30);

    let session = fake.session_for(MONITOR).expect("session");
    assert_eq!(session.connected, vec![overlay.id]);
    assert_eq!(session.tuning.demand, Some(RefreshRate::Fps30));
    assert!(session.tuning.adaptive);
    assert_eq!(session.tuning.resolution_scale_percent, 100);

    let surface = fake.surface(overlay.id).expect("surface");
    assert_eq!(surface.spec, overlay.config.surface_spec(false, false));
    assert_eq!(surface.session, Some(session.id));
    assert_eq!(engine.overlays(), vec![overlay.clone()]);
    assert_eq!(engine.overlay(overlay.id), Ok(overlay));
}

#[test]
fn the_users_settings_are_the_defaults_of_a_new_overlay() {
    let backend = FakeBackend::new();
    let fake = backend.handle();
    fake.set_sources(sample_sources());
    let settings = EngineSettings {
        default_refresh_rate: RefreshRate::Fps60,
        default_opacity_percent: 55,
        adaptive_refresh: false,
        resolution_scale_percent: 50,
        exclude_overlays_from_capture: true,
        snap_distance: Some(12),
    };
    let mut engine = Engine::new(backend, settings);
    let overlay = create(&mut engine, WINDOW);
    assert_eq!(overlay.config.refresh_rate, RefreshRate::Fps60);
    assert_eq!(overlay.config.opacity_percent, 55);
    assert!(overlay.config.exclude_from_capture);
    let tuning = fake.session_for(WINDOW).expect("session").tuning;
    assert!(!tuning.adaptive);
    assert_eq!(tuning.resolution_scale_percent, 50);
}

#[test]
fn an_overlay_can_be_created_hidden_and_then_costs_no_capture() {
    let (mut engine, fake) = setup();
    let request = CreateOverlay {
        visible: Some(false),
        ..CreateOverlay::of(MONITOR)
    };
    let overlay = engine.create_overlay(&request).expect("create");
    assert_eq!(overlay.state, OverlayState::Hidden);
    assert_eq!(demand(&fake, MONITOR), None);
    assert_eq!(
        fake.deliver_frame(session_of(&fake, MONITOR), Duration::ZERO),
        0
    );
}

#[test]
fn ids_are_never_given_out_twice() {
    let (mut engine, fake) = setup();
    let first = create(&mut engine, MONITOR);
    engine.close_overlay(first.id).expect("close");
    fake.fail_next(FakeCall::CreateSurface, BackendError::DeviceLost);
    engine
        .create_overlay(&CreateOverlay::of(MONITOR))
        .expect_err("fails");
    let second = create(&mut engine, MONITOR);
    assert!(second.id > OverlayId(first.id.0 + 1));
}

// ----------------------------------------------------------------- sharing

#[test]
fn overlays_of_one_source_share_exactly_one_session() {
    let (mut engine, fake) = setup();
    let ids: Vec<OverlayId> = (0..8).map(|_| create(&mut engine, WINDOW).id).collect();

    assert_eq!(
        engine.stats(),
        EngineStats {
            overlays: 8,
            sessions: 1
        }
    );
    assert_eq!(fake.stats().sessions_started, 1);
    assert_eq!(fake.session_for(WINDOW).expect("session").connected, ids);

    for (closed, id) in ids.iter().enumerate() {
        assert_eq!(
            fake.stats().live_sessions,
            1,
            "still used by {} overlays",
            8 - closed
        );
        engine.close_overlay(*id).expect("close");
    }
    nothing_left(&engine, &fake);
    assert_eq!(fake.stats().sessions_started, 1);
}

#[test]
fn regions_of_one_monitor_share_its_session() {
    let (mut engine, fake) = setup();
    for x in [0, 500, 1000] {
        let request = CreateOverlay {
            crop: Some(Rect::new(x, 0, 400, 300)),
            ..CreateOverlay::of(MONITOR)
        };
        let overlay = engine.create_overlay(&request).expect("create");
        assert_eq!(overlay.config.crop, Some(Rect::new(x, 0, 400, 300)));
    }
    create(&mut engine, MONITOR);
    assert_eq!(
        engine.stats(),
        EngineStats {
            overlays: 4,
            sessions: 1
        }
    );
    assert_eq!(fake.stats().sessions_started, 1);
}

#[test]
fn different_sources_and_cursor_choices_get_their_own_sessions() {
    let (mut engine, fake) = setup();
    create(&mut engine, MONITOR);
    create(&mut engine, OTHER_MONITOR);
    create(&mut engine, WINDOW);
    assert_eq!(engine.stats().sessions, 3);

    let request = CreateOverlay {
        show_cursor: Some(false),
        ..CreateOverlay::of(WINDOW)
    };
    engine.create_overlay(&request).expect("create");
    assert_eq!(engine.stats().sessions, 4);
    assert!(
        fake.session_for(WINDOW).is_none(),
        "two sessions capture the window"
    );
    assert_eq!(engine.close_all(), 4);
    nothing_left(&engine, &fake);
}

#[test]
fn closing_one_overlay_leaves_the_others_running() {
    let (mut engine, fake) = setup();
    let first = create(&mut engine, MONITOR);
    let second = create(&mut engine, MONITOR);
    engine.close_overlay(first.id).expect("close");

    assert_eq!(
        engine.overlay(first.id),
        Err(EngineError::NotFound(first.id))
    );
    assert_eq!(
        engine.close_overlay(first.id),
        Err(EngineError::NotFound(first.id))
    );
    assert_eq!(
        fake.session_for(MONITOR).expect("session").connected,
        vec![second.id]
    );
    assert_eq!(
        engine.overlay(second.id).expect("second").state,
        OverlayState::Live
    );
    assert!(fake.surface(first.id).is_none());
}

#[test]
fn dropping_the_engine_closes_everything() {
    let (mut engine, fake) = setup();
    create(&mut engine, MONITOR);
    create(&mut engine, WINDOW);
    drop(engine);
    let stats = fake.stats();
    assert_eq!((stats.live_sessions, stats.live_surfaces), (0, 0));
}

// --------------------------------------------------- demand and frame pacing

#[test]
fn a_session_works_for_its_fastest_overlay_only() {
    let (mut engine, fake) = setup();
    let slow = create(&mut engine, MONITOR);
    let fast = create(&mut engine, MONITOR);
    patch(&mut engine, slow.id, rate(RefreshRate::Fps15));
    assert_eq!(demand(&fake, MONITOR), Some(RefreshRate::Fps30));
    patch(&mut engine, fast.id, rate(RefreshRate::Fps60));
    assert_eq!(demand(&fake, MONITOR), Some(RefreshRate::Fps60));

    patch(&mut engine, fast.id, hide());
    assert_eq!(demand(&fake, MONITOR), Some(RefreshRate::Fps15));
    patch(&mut engine, fast.id, show());
    patch(&mut engine, fast.id, freeze(true));
    assert_eq!(demand(&fake, MONITOR), Some(RefreshRate::Fps15));
    engine.close_overlay(slow.id).expect("close");
    assert_eq!(
        demand(&fake, MONITOR),
        None,
        "only a frozen overlay is left"
    );
    patch(&mut engine, fast.id, freeze(false));
    assert_eq!(demand(&fake, MONITOR), Some(RefreshRate::Fps60));
}

#[test]
fn hidden_and_frozen_overlays_draw_nothing_and_stop_the_capture() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, MONITOR);
    let other = create(&mut engine, MONITOR);
    let session = session_of(&fake, MONITOR);
    patch(&mut engine, overlay.id, rate(RefreshRate::Fps60));
    patch(&mut engine, other.id, rate(RefreshRate::Fps60));

    fake.deliver_frames(session, Duration::ZERO, SECOND, SOURCE_60);
    assert_eq!(presented(&fake, overlay.id), 60);

    // Hidden: the other overlay keeps the capture running, this one draws nothing.
    let info = patch(&mut engine, overlay.id, hide());
    assert_eq!(info.state, OverlayState::Hidden);
    fake.deliver_frames(session, SECOND, SECOND * 2, SOURCE_60);
    assert_eq!(presented(&fake, overlay.id), 60);
    assert_eq!(presented(&fake, other.id), 120);

    // Frozen and shown again: still nothing new.
    patch(&mut engine, overlay.id, freeze(true));
    let info = patch(&mut engine, overlay.id, show());
    assert_eq!(info.state, OverlayState::Frozen);
    assert!(info.frozen);
    fake.deliver_frames(session, SECOND * 2, SECOND * 3, SOURCE_60);
    assert_eq!(presented(&fake, overlay.id), 60);

    // With the other one hidden too, the session captures nothing at all.
    patch(&mut engine, other.id, hide());
    assert_eq!(demand(&fake, MONITOR), None);
    let captured = fake.session_for(MONITOR).expect("session").frames_captured;
    fake.deliver_frames(session, SECOND * 3, SECOND * 4, SOURCE_60);
    assert_eq!(
        fake.session_for(MONITOR).expect("session").frames_captured,
        captured
    );
    assert_eq!(
        fake.stats().sessions_started,
        1,
        "pausing must not restart the capture"
    );

    // Unfreezing draws the very next frame.
    let info = patch(&mut engine, overlay.id, freeze(false));
    assert_eq!(info.state, OverlayState::Live);
    assert_eq!(fake.deliver_frame(session, SECOND * 4), 1);
    assert_eq!(presented(&fake, overlay.id), 61);
}

#[test]
fn each_overlay_keeps_its_own_refresh_rate_on_a_shared_session() {
    let (mut engine, fake) = setup();
    let rates = [RefreshRate::Fps60, RefreshRate::Fps30, RefreshRate::Fps15];
    let ids: Vec<OverlayId> = rates
        .iter()
        .map(|rate| {
            let request = CreateOverlay {
                refresh_rate: Some(*rate),
                ..CreateOverlay::of(WINDOW)
            };
            engine.create_overlay(&request).expect("create").id
        })
        .collect();
    let session = session_of(&fake, WINDOW);
    fake.deliver_frames(session, Duration::ZERO, SECOND * 2, SOURCE_60);

    assert_eq!(
        fake.session_for(WINDOW).expect("session").frames_captured,
        120
    );
    assert_eq!(presented(&fake, ids[0]), 120);
    assert_eq!(presented(&fake, ids[1]), 60);
    assert_eq!(presented(&fake, ids[2]), 30);
}

#[test]
fn changed_settings_retune_running_sessions() {
    let (mut engine, fake) = setup();
    create(&mut engine, MONITOR);
    create(&mut engine, WINDOW);
    engine.apply_settings(EngineSettings {
        adaptive_refresh: false,
        resolution_scale_percent: 25,
        ..EngineSettings::default()
    });
    for session in fake.sessions() {
        assert!(!session.tuning.adaptive);
        assert_eq!(session.tuning.resolution_scale_percent, 25);
        assert_eq!(session.tuning.demand, Some(RefreshRate::Fps30));
    }
    assert_eq!(fake.stats().sessions_started, 2);
}

#[test]
fn a_failed_retune_does_not_fail_the_change_and_is_tried_again() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, MONITOR);
    fake.fail_next(FakeCall::Tune, BackendError::Failed("busy".into()));
    let info = patch(&mut engine, overlay.id, hide());
    assert_eq!(info.state, OverlayState::Hidden);
    assert_eq!(
        demand(&fake, MONITOR),
        Some(RefreshRate::Fps30),
        "the retune failed"
    );

    // The next change of any kind brings the session in line.
    patch(
        &mut engine,
        overlay.id,
        OverlayPatch {
            opacity_percent: Some(50),
            ..Default::default()
        },
    );
    assert_eq!(demand(&fake, MONITOR), None);
}

// ---------------------------------------------------------------- updating

#[test]
fn a_patch_reaches_the_window() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, MONITOR);
    let changes = OverlayPatch {
        name: Some("  Chart  ".into()),
        crop: Some(Some(Rect::new(100, 100, 300, 200))),
        frame: Some(Rect::new(10, 20, 300, 200)),
        opacity_percent: Some(60),
        click_through: Some(true),
        always_on_top: Some(false),
        exclude_from_capture: Some(true),
        ..Default::default()
    };
    let info = patch(&mut engine, overlay.id, changes);
    assert_eq!(info.config.name, "Chart");
    let spec = fake.surface(overlay.id).expect("surface").spec;
    assert_eq!(spec, info.config.surface_spec(false, false));
    assert_eq!(spec.crop, Some(Rect::new(100, 100, 300, 200)));
    assert_eq!(spec.frame, Rect::new(10, 20, 300, 200));
    assert_eq!(spec.opacity_percent, 60);
    assert!(spec.click_through && spec.exclude_from_capture && !spec.always_on_top);
    assert_eq!(
        fake.stats().sessions_started,
        1,
        "none of this restarts the capture"
    );

    let info = patch(
        &mut engine,
        overlay.id,
        OverlayPatch {
            crop: Some(None),
            ..Default::default()
        },
    );
    assert_eq!(info.config.crop, None);
    assert_eq!(fake.surface(overlay.id).expect("surface").spec.crop, None);
}

#[test]
fn a_crop_in_a_patch_is_limited_to_the_running_source() {
    let (mut engine, _fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    let info = patch(
        &mut engine,
        overlay.id,
        OverlayPatch {
            crop: Some(Some(Rect::new(1000, 600, 800, 800))),
            ..Default::default()
        },
    );
    assert_eq!(info.config.crop, Some(Rect::new(1000, 600, 280, 120)));
    let outside = OverlayPatch {
        crop: Some(Some(Rect::new(1280, 0, 10, 10))),
        ..Default::default()
    };
    assert_eq!(
        engine.update_overlay(overlay.id, &outside),
        Err(EngineError::Invalid(ConfigError::CropOutsideSource))
    );
}

#[test]
fn a_rejected_patch_changes_nothing() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, MONITOR);
    let before = fake.surface(overlay.id).expect("surface");
    let bad = OverlayPatch {
        opacity_percent: Some(5),
        visible: Some(false),
        ..Default::default()
    };
    assert_eq!(
        engine.update_overlay(overlay.id, &bad),
        Err(EngineError::Invalid(ConfigError::OpacityOutOfRange))
    );
    assert_eq!(engine.overlay(overlay.id), Ok(overlay.clone()));
    assert_eq!(fake.surface(overlay.id).expect("surface"), before);
    assert_eq!(
        engine.update_overlay(OverlayId(999), &hide()),
        Err(EngineError::NotFound(OverlayId(999)))
    );
}

#[test]
fn a_window_that_cannot_take_the_change_is_put_back() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, MONITOR);
    fake.fail_next(
        FakeCall::Apply,
        BackendError::Failed("resize failed".into()),
    );
    let change = OverlayPatch {
        frame: Some(Rect::new(0, 0, 640, 360)),
        visible: Some(false),
        frozen: Some(true),
        ..Default::default()
    };
    assert_eq!(
        engine.update_overlay(overlay.id, &change),
        Err(EngineError::Backend(BackendError::Failed(
            "resize failed".into()
        )))
    );
    assert_eq!(engine.overlay(overlay.id), Ok(overlay.clone()));
    assert_eq!(
        fake.surface(overlay.id).expect("surface").spec,
        overlay.config.surface_spec(false, false)
    );
    assert_eq!(demand(&fake, MONITOR), Some(RefreshRate::Fps30));
}

#[test]
fn moving_an_overlay_to_another_source_swaps_sessions() {
    let (mut engine, fake) = setup();
    let stays = create(&mut engine, MONITOR);
    let request = CreateOverlay {
        crop: Some(Rect::new(0, 0, 100, 100)),
        ..CreateOverlay::of(MONITOR)
    };
    let moves = engine.create_overlay(&request).expect("create");

    let info = patch(&mut engine, moves.id, retarget(WINDOW));
    assert_eq!(info.config.source.target, WINDOW);
    assert_eq!(info.config.source.label.reveal(), "Sample video");
    assert_eq!(
        info.config.crop, None,
        "the old crop does not fit the new source"
    );
    assert_eq!(info.source_size, Some(Size::new(1280, 720)));
    assert_eq!(info.state, OverlayState::Live);
    assert_eq!(
        fake.session_for(MONITOR).expect("monitor").connected,
        vec![stays.id]
    );
    assert_eq!(
        fake.session_for(WINDOW).expect("window").connected,
        vec![moves.id]
    );

    // Moving the last user away stops the session it leaves.
    patch(&mut engine, stays.id, retarget(WINDOW));
    assert!(fake.session_for(MONITOR).is_none());
    assert_eq!(engine.stats().sessions, 1);
    assert_eq!(fake.stats().sessions_started, 2);

    // Naming the source an overlay already shows changes nothing.
    patch(&mut engine, stays.id, retarget(WINDOW));
    assert_eq!(fake.stats().sessions_started, 2);
}

#[test]
fn a_failed_move_keeps_the_overlay_on_its_old_source() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, MONITOR);
    fake.refuse(WINDOW);
    let change = OverlayPatch {
        opacity_percent: Some(40),
        ..retarget(WINDOW)
    };
    assert_eq!(
        engine.update_overlay(overlay.id, &change),
        Err(EngineError::Backend(BackendError::SourceRefused))
    );
    assert_eq!(engine.overlay(overlay.id), Ok(overlay.clone()));
    assert_eq!(
        fake.session_for(MONITOR).expect("session").connected,
        vec![overlay.id]
    );
    assert_eq!(
        fake.surface(overlay.id)
            .expect("surface")
            .spec
            .opacity_percent,
        100
    );
    assert_eq!(
        fake.stats().sessions_started,
        1,
        "the old capture was never stopped"
    );

    assert_eq!(
        engine.update_overlay(overlay.id, &retarget(CaptureTarget::window(404))),
        Err(EngineError::Backend(BackendError::SourceNotFound))
    );
    assert_eq!(engine.overlay(overlay.id), Ok(overlay));
}

#[test]
fn a_move_that_fails_while_connecting_returns_to_the_old_session() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, MONITOR);
    fake.fail_next(FakeCall::Connect, BackendError::Failed("no".into()));
    engine
        .update_overlay(overlay.id, &retarget(WINDOW))
        .expect_err("connect fails");
    assert_eq!(engine.overlay(overlay.id), Ok(overlay.clone()));
    assert_eq!(
        fake.session_for(MONITOR).expect("session").connected,
        vec![overlay.id]
    );
    assert!(
        fake.session_for(WINDOW).is_none(),
        "the unused session was stopped"
    );
    assert_eq!(engine.stats().sessions, 1);
}

#[test]
fn a_move_that_cannot_return_leaves_the_overlay_marked_as_lost() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, MONITOR);
    fake.fail_next(FakeCall::Connect, BackendError::Failed("new".into()));
    fake.fail_next(FakeCall::Connect, BackendError::Failed("old".into()));
    assert_eq!(
        engine.update_overlay(overlay.id, &retarget(WINDOW)),
        Err(EngineError::Backend(BackendError::Failed("new".into())))
    );
    let info = engine.overlay(overlay.id).expect("overlay");
    assert_eq!(info.state, OverlayState::SourceLost);
    assert_eq!(info.lost_reason, Some(SessionEndReason::Failed));
    assert_eq!(info.config, overlay.config);
    assert_eq!(engine.stats().sessions, 0);
    assert_eq!(fake.stats().live_sessions, 0);

    let info = engine.reconnect_overlay(overlay.id).expect("reconnect");
    assert_eq!(info.state, OverlayState::Live);
}

#[test]
fn changing_the_cursor_choice_moves_only_that_overlay() {
    let (mut engine, fake) = setup();
    let first = create(&mut engine, MONITOR);
    let second = create(&mut engine, MONITOR);
    patch(
        &mut engine,
        second.id,
        OverlayPatch {
            show_cursor: Some(false),
            ..Default::default()
        },
    );
    let sessions = fake.sessions();
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0].connected, vec![first.id]);
    assert!(sessions[0].key.show_cursor);
    assert_eq!(sessions[1].connected, vec![second.id]);
    assert!(!sessions[1].key.show_cursor);

    patch(
        &mut engine,
        second.id,
        OverlayPatch {
            show_cursor: Some(true),
            ..Default::default()
        },
    );
    assert_eq!(
        fake.session_for(MONITOR).expect("shared").connected,
        vec![first.id, second.id]
    );
}

// ------------------------------------------------------- errors on creation

#[test]
fn a_source_that_does_not_exist_or_is_refused_creates_nothing() {
    let (mut engine, fake) = setup();
    assert_eq!(
        engine.create_overlay(&CreateOverlay::of(CaptureTarget::window(404))),
        Err(EngineError::Backend(BackendError::SourceNotFound))
    );
    fake.refuse(WINDOW);
    assert_eq!(
        engine.create_overlay(&CreateOverlay::of(WINDOW)),
        Err(EngineError::Backend(BackendError::SourceRefused))
    );
    nothing_left(&engine, &fake);
    assert_eq!(fake.stats().sessions_started, 0);

    // A refused source does not get in the way of the others.
    assert_eq!(create(&mut engine, MONITOR).state, OverlayState::Live);
}

#[test]
fn without_permission_nothing_is_listed_or_created() {
    let (mut engine, fake) = setup();
    fake.set_permission(PermissionState::Denied);
    assert_eq!(engine.permission(), PermissionState::Denied);
    assert_eq!(
        engine.list_sources(),
        Err(EngineError::Backend(BackendError::PermissionDenied))
    );
    assert_eq!(
        engine.create_overlay(&CreateOverlay::of(MONITOR)),
        Err(EngineError::Backend(BackendError::PermissionDenied))
    );
    nothing_left(&engine, &fake);

    fake.set_permission(PermissionState::Granted);
    assert_eq!(engine.request_permission(), PermissionState::Granted);
    assert_eq!(engine.list_sources(), Ok(sample_sources()));
}

#[test]
fn an_invalid_request_creates_nothing() {
    let (mut engine, fake) = setup();
    let request = CreateOverlay {
        frame: Some(Rect::new(0, 0, 4, 4)),
        ..CreateOverlay::of(MONITOR)
    };
    assert_eq!(
        engine.create_overlay(&request),
        Err(EngineError::Invalid(ConfigError::FrameSizeOutOfRange))
    );
    nothing_left(&engine, &fake);
    assert_eq!(fake.stats().surfaces_built, 0);
}

#[test]
fn a_failure_at_any_step_of_creation_leaves_nothing_behind() {
    for call in [
        FakeCall::CreateSurface,
        FakeCall::StartSession,
        FakeCall::Connect,
    ] {
        let (mut engine, fake) = setup();
        fake.fail_next(call, BackendError::Failed("injected".into()));
        assert_eq!(
            engine.create_overlay(&CreateOverlay::of(MONITOR)),
            Err(EngineError::Backend(BackendError::Failed(
                "injected".into()
            ))),
            "{call:?}"
        );
        nothing_left(&engine, &fake);
        assert!(engine.overlays().is_empty());

        // And the next attempt works.
        assert_eq!(
            create(&mut engine, MONITOR).state,
            OverlayState::Live,
            "{call:?}"
        );
    }
}

#[test]
fn a_failed_overlay_does_not_disturb_a_session_others_use() {
    let (mut engine, fake) = setup();
    let first = create(&mut engine, MONITOR);
    fake.fail_next(FakeCall::Connect, BackendError::Failed("injected".into()));
    engine
        .create_overlay(&CreateOverlay::of(MONITOR))
        .expect_err("connect fails");
    assert_eq!(
        fake.session_for(MONITOR).expect("session").connected,
        vec![first.id]
    );
    assert_eq!(
        engine.stats(),
        EngineStats {
            overlays: 1,
            sessions: 1
        }
    );
    assert_eq!(fake.stats().live_surfaces, 1);
}

// ------------------------------------------------------------- losing things

#[test]
fn a_closed_source_marks_every_overlay_on_it_as_lost() {
    let (mut engine, fake) = setup();
    let a = create(&mut engine, WINDOW);
    let b = create(&mut engine, WINDOW);
    let other = create(&mut engine, MONITOR);
    patch(&mut engine, b.id, hide());

    let event = fake.end_session(session_of(&fake, WINDOW), SessionEndReason::SourceClosed);
    assert!(engine.handle_event(event));

    for id in [a.id, b.id] {
        let info = engine.overlay(id).expect("overlay");
        assert_eq!(info.state, OverlayState::SourceLost, "also when hidden");
        assert_eq!(info.lost_reason, Some(SessionEndReason::SourceClosed));
        assert_eq!(info.source_size, None);
        assert_eq!(fake.surface(id).expect("window stays").session, None);
    }
    assert_eq!(
        engine.overlay(other.id).expect("other").state,
        OverlayState::Live
    );
    assert_eq!(
        engine.stats(),
        EngineStats {
            overlays: 3,
            sessions: 1
        }
    );
    assert_eq!(
        fake.stats().live_sessions,
        1,
        "the ended session was cleaned up"
    );

    // The same news twice, or news about a session that never was, changes nothing.
    assert!(!engine.handle_event(event));
    assert!(!engine.handle_event(BackendEvent::SessionEnded {
        session: SessionId(999),
        reason: SessionEndReason::Failed,
    }));
}

#[test]
fn a_lost_overlay_can_still_be_changed_and_closed() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    let event = fake.end_session(session_of(&fake, WINDOW), SessionEndReason::StoppedBySystem);
    engine.handle_event(event);

    let info = patch(
        &mut engine,
        overlay.id,
        OverlayPatch {
            opacity_percent: Some(30),
            ..hide()
        },
    );
    assert_eq!(info.state, OverlayState::SourceLost);
    assert_eq!(info.config.opacity_percent, 30);
    assert_eq!(
        engine.stats().sessions,
        0,
        "changing a lost overlay starts no capture"
    );

    engine.close_overlay(overlay.id).expect("close");
    nothing_left(&engine, &fake);
}

#[test]
fn a_lost_overlay_reconnects_to_its_source_or_moves_to_another() {
    let (mut engine, fake) = setup();
    let a = create(&mut engine, WINDOW);
    let b = create(&mut engine, WINDOW);
    let event = fake.end_session(session_of(&fake, WINDOW), SessionEndReason::Failed);
    engine.handle_event(event);

    // Naming the same source again is the request to try once more.
    let info = patch(&mut engine, a.id, retarget(WINDOW));
    assert_eq!(info.state, OverlayState::Live);
    assert_eq!(info.lost_reason, None);
    assert_eq!(info.source_size, Some(Size::new(1280, 720)));

    let info = engine.reconnect_overlay(b.id).expect("reconnect");
    assert_eq!(info.state, OverlayState::Live);
    assert_eq!(
        fake.session_for(WINDOW).expect("shared again").connected,
        vec![a.id, b.id]
    );
    assert_eq!(fake.stats().sessions_started, 2);

    // Reconnecting an overlay that has its source does nothing.
    engine.reconnect_overlay(b.id).expect("no-op");
    assert_eq!(fake.stats().sessions_started, 2);
}

#[test]
fn a_reconnect_that_fails_leaves_the_overlay_lost() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    let event = fake.end_session(session_of(&fake, WINDOW), SessionEndReason::SourceClosed);
    engine.handle_event(event);
    let mut sources = sample_sources();
    sources.windows.retain(|window| window.id != 101);
    fake.set_sources(sources);

    assert_eq!(
        engine.reconnect_overlay(overlay.id),
        Err(EngineError::Backend(BackendError::SourceNotFound))
    );
    assert_eq!(
        engine.update_overlay(overlay.id, &retarget(WINDOW)),
        Err(EngineError::Backend(BackendError::SourceNotFound))
    );
    let info = engine.overlay(overlay.id).expect("overlay");
    assert_eq!(info.state, OverlayState::SourceLost);
    assert_eq!(info.lost_reason, Some(SessionEndReason::SourceClosed));

    // It can be pointed at something that exists instead.
    let info = patch(&mut engine, overlay.id, retarget(MONITOR));
    assert_eq!(info.state, OverlayState::Live);
    assert_eq!(info.config.source.target, MONITOR);
}

#[test]
fn captures_restart_by_themselves_after_the_graphics_device_was_lost() {
    let (mut engine, fake) = setup();
    let a = create(&mut engine, MONITOR);
    let b = create(&mut engine, MONITOR);
    patch(&mut engine, b.id, freeze(true));
    let old = session_of(&fake, MONITOR);

    assert!(engine.handle_event(fake.end_session(old, SessionEndReason::DeviceLost)));

    let session = fake.session_for(MONITOR).expect("restarted");
    assert_ne!(session.id, old);
    assert_eq!(session.connected, vec![a.id, b.id]);
    assert_eq!(session.tuning.demand, Some(RefreshRate::Fps30));
    assert_eq!(engine.overlay(a.id).expect("a").state, OverlayState::Live);
    let frozen = engine.overlay(b.id).expect("b");
    assert_eq!(
        frozen.state,
        OverlayState::Frozen,
        "what the user chose survives"
    );
    assert_eq!(frozen.lost_reason, None);
    assert_eq!(fake.stats().sessions_started, 2);
}

#[test]
fn a_restart_after_device_loss_that_fails_leaves_the_overlays_lost() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, MONITOR);
    fake.fail_next(FakeCall::StartSession, BackendError::DeviceLost);
    let event = fake.end_session(session_of(&fake, MONITOR), SessionEndReason::DeviceLost);
    assert!(engine.handle_event(event));
    let info = engine.overlay(overlay.id).expect("overlay");
    assert_eq!(info.state, OverlayState::SourceLost);
    assert_eq!(info.lost_reason, Some(SessionEndReason::DeviceLost));
    assert_eq!(fake.stats().live_sessions, 0);
}

#[test]
fn a_resized_source_and_a_moved_window_update_the_record() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    let session = session_of(&fake, WINDOW);

    let resized = BackendEvent::SourceResized {
        session,
        size: Size::new(640, 480),
    };
    assert!(engine.handle_event(resized));
    assert!(!engine.handle_event(resized), "nothing new the second time");
    assert_eq!(
        engine.overlay(overlay.id).expect("overlay").source_size,
        Some(Size::new(640, 480))
    );

    let frame = Rect::new(-300, 40, 200, 100);
    let moved = BackendEvent::SurfaceMoved {
        overlay: overlay.id,
        frame,
    };
    assert!(engine.handle_event(moved));
    assert!(!engine.handle_event(moved));
    assert_eq!(
        engine.overlay(overlay.id).expect("overlay").config.frame,
        frame
    );
    // The backend is told the frame as well: a description that was on its
    // way while the user let go would otherwise leave the window elsewhere.
    assert_eq!(fake.surface(overlay.id).expect("surface").spec.frame, frame);

    assert!(!engine.handle_event(BackendEvent::SurfaceMoved {
        overlay: OverlayId(999),
        frame
    }));
    assert!(!engine.handle_event(BackendEvent::SourceResized {
        session: SessionId(999),
        size: Size::new(1, 1),
    }));
}

// ----------------------------------------------------------------- pooling

#[test]
fn a_closed_overlays_window_is_reused_by_the_next_overlay() {
    let (mut engine, fake) = setup();
    let first = create(&mut engine, MONITOR);
    let window = fake.surface(first.id).expect("surface").native_window;
    let session = session_of(&fake, MONITOR);
    fake.deliver_frame(session, Duration::ZERO);
    engine.close_overlay(first.id).expect("close");
    assert_eq!(fake.stats().pooled_surfaces, 1);

    let second = create(&mut engine, WINDOW);
    let reused = fake.surface(second.id).expect("surface");
    assert_eq!(reused.native_window, window);
    assert_eq!(
        reused.frames_presented, 0,
        "nothing of the earlier overlay is carried over"
    );
    assert_eq!(reused.spec, second.config.surface_spec(false, false));
    assert_eq!(
        fake.stats(),
        FakeStats {
            live_sessions: 1,
            sessions_started: 2,
            live_surfaces: 1,
            surfaces_built: 1,
            pooled_surfaces: 0,
            surfaces_destroyed: 0,
        }
    );
}

#[test]
fn opening_and_closing_overlays_many_times_builds_one_window() {
    let (mut engine, fake) = setup();
    for _ in 0..100 {
        let overlay = create(&mut engine, MONITOR);
        engine.close_overlay(overlay.id).expect("close");
    }
    nothing_left(&engine, &fake);
    let stats = fake.stats();
    assert_eq!(stats.surfaces_built, 1);
    assert_eq!(stats.surfaces_destroyed, 0);
    assert_eq!(stats.sessions_started, 100);
}

#[test]
fn the_pool_is_bounded() {
    let (mut engine, fake) = setup();
    fake.set_pool_capacity(2);
    let ids: Vec<OverlayId> = (0..5).map(|_| create(&mut engine, MONITOR).id).collect();
    assert_eq!(fake.stats().surfaces_built, 5);
    for id in ids {
        engine.close_overlay(id).expect("close");
    }
    let stats = fake.stats();
    assert_eq!(stats.pooled_surfaces, 2);
    assert_eq!(stats.surfaces_destroyed, 3);
}

// ------------------------------------------------- found in the code review

#[test]
fn retrying_a_lost_region_keeps_its_crop() {
    let (mut engine, fake) = setup();
    let crop = Rect::new(10, 10, 100, 100);
    let request = CreateOverlay {
        crop: Some(crop),
        ..CreateOverlay::of(MONITOR)
    };
    let overlay = engine.create_overlay(&request).expect("create");
    let event = fake.end_session(
        session_of(&fake, MONITOR),
        SessionEndReason::StoppedBySystem,
    );
    engine.handle_event(event);

    let info = patch(&mut engine, overlay.id, retarget(MONITOR));
    assert_eq!(info.state, OverlayState::Live);
    assert_eq!(
        info.config.crop,
        Some(crop),
        "the region must not turn into the whole monitor"
    );
    assert_eq!(
        fake.surface(overlay.id).expect("surface").spec.crop,
        Some(crop)
    );
}

#[test]
fn a_frame_reported_outside_the_limits_does_not_lock_the_overlay() {
    let (mut engine, _fake) = setup();
    let overlay = create(&mut engine, MONITOR);
    let moved = BackendEvent::SurfaceMoved {
        overlay: overlay.id,
        frame: Rect::new(5, 6, 20, 40_000),
    };
    assert!(engine.handle_event(moved));
    let info = engine.overlay(overlay.id).expect("overlay");
    assert_eq!(info.config.frame, Rect::new(5, 6, 32, 16_384));

    // Whatever was reported, the overlay can still be changed.
    assert_eq!(
        patch(&mut engine, overlay.id, hide()).state,
        OverlayState::Hidden
    );
    let dimmed = OverlayPatch {
        opacity_percent: Some(40),
        ..Default::default()
    };
    assert_eq!(
        patch(&mut engine, overlay.id, dimmed)
            .config
            .opacity_percent,
        40
    );
}

#[test]
fn a_new_overlay_never_joins_a_capture_that_has_already_ended() {
    let (mut engine, fake) = setup();
    let first = create(&mut engine, MONITOR);
    let dead = session_of(&fake, MONITOR);
    // The capture ended, and the news has not been handled yet.
    let late_news = fake.end_session_silently(dead, SessionEndReason::Failed);

    let second = create(&mut engine, MONITOR);
    assert_eq!(second.state, OverlayState::Live);
    let session = fake.session_for(MONITOR).expect("a fresh session");
    assert_ne!(session.id, dead);
    assert_eq!(session.connected, vec![second.id]);

    let lost = engine.overlay(first.id).expect("first");
    assert_eq!(lost.state, OverlayState::SourceLost);
    assert_eq!(lost.lost_reason, Some(SessionEndReason::Failed));

    // The news arrives after all and changes nothing any more.
    assert!(!engine.handle_event(late_news));
    assert_eq!(
        engine.overlay(second.id).expect("second").state,
        OverlayState::Live
    );
    assert_eq!(
        engine.stats(),
        EngineStats {
            overlays: 2,
            sessions: 1
        }
    );
    assert_eq!(fake.stats().live_sessions, 1);
}

#[test]
fn moving_onto_a_capture_that_died_with_the_device_restarts_it_for_everyone() {
    let (mut engine, fake) = setup();
    let on_window = create(&mut engine, WINDOW);
    let mover = create(&mut engine, MONITOR);
    let dead = session_of(&fake, WINDOW);
    fake.end_session_silently(dead, SessionEndReason::DeviceLost);

    let info = patch(&mut engine, mover.id, retarget(WINDOW));
    assert_eq!(info.state, OverlayState::Live);
    let session = fake.session_for(WINDOW).expect("restarted");
    assert_ne!(session.id, dead);
    assert_eq!(session.connected, vec![on_window.id, mover.id]);
    assert_eq!(
        engine.overlay(on_window.id).expect("other").state,
        OverlayState::Live
    );
    assert_eq!(fake.stats().live_sessions, 1);
}

#[test]
fn an_overlay_of_a_minimized_window_appears_on_a_monitor() {
    let (mut engine, fake) = setup();
    let mut sources = sample_sources();
    sources.windows[0].bounds = Rect::new(-32_000, -32_000, 160, 28);
    sources.windows[0].minimized = true;
    fake.set_sources(sources.clone());

    let overlay = create(&mut engine, WINDOW);
    let frame = overlay.config.frame;
    assert!(
        sources
            .monitors
            .iter()
            .any(|monitor| frame.intersection(monitor.bounds) == Some(frame)),
        "{frame:?} is off screen"
    );

    // Even when the monitors cannot be listed, the overlay is still created.
    fake.fail_next(FakeCall::ListSources, BackendError::Failed("busy".into()));
    assert_eq!(create(&mut engine, WINDOW).state, OverlayState::Live);
}

#[test]
fn a_new_crop_is_never_drawn_over_the_old_source() {
    let (mut engine, fake) = setup();
    let request = CreateOverlay {
        crop: Some(Rect::new(0, 0, 400, 300)),
        ..CreateOverlay::of(MONITOR)
    };
    let overlay = engine.create_overlay(&request).expect("create");
    let before = fake
        .surface(overlay.id)
        .expect("surface")
        .applied_while_on
        .len();

    // Moving clears the crop. While still on the monitor, the overlay must
    // keep the crop that hides the rest of that monitor.
    patch(&mut engine, overlay.id, retarget(WINDOW));
    let surface = fake.surface(overlay.id).expect("surface");
    assert_eq!(surface.spec.crop, None);
    assert_eq!(
        surface.applied_while_on[before..],
        [None],
        "the new description was applied between the two sources, once"
    );
    assert_eq!(surface.session, Some(session_of(&fake, WINDOW)));
}

#[test]
fn a_move_whose_new_description_is_rejected_returns_to_the_old_source() {
    let (mut engine, fake) = setup();
    let request = CreateOverlay {
        crop: Some(Rect::new(0, 0, 400, 300)),
        ..CreateOverlay::of(MONITOR)
    };
    let overlay = engine.create_overlay(&request).expect("create");
    fake.fail_next(FakeCall::Apply, BackendError::Failed("no".into()));
    engine
        .update_overlay(overlay.id, &retarget(WINDOW))
        .expect_err("apply fails");

    assert_eq!(engine.overlay(overlay.id), Ok(overlay.clone()));
    let surface = fake.surface(overlay.id).expect("surface");
    assert_eq!(surface.spec, overlay.config.surface_spec(false, false));
    assert_eq!(surface.session, Some(session_of(&fake, MONITOR)));
    assert!(fake.session_for(WINDOW).is_none());
    assert_eq!(
        fake.stats().sessions_started,
        2,
        "the monitor capture never stopped"
    );
}

#[test]
fn a_device_that_keeps_failing_does_not_restart_captures_in_circles() {
    let (mut engine, fake) = setup();
    let ids: Vec<OverlayId> = (0..8).map(|_| create(&mut engine, MONITOR).id).collect();
    let session = session_of(&fake, MONITOR);

    // Every restarted capture dies at once, as if the device were lost again.
    fake.end_new_sessions(Some(SessionEndReason::DeviceLost));
    assert!(engine.handle_event(fake.end_session(session, SessionEndReason::DeviceLost)));

    assert!(
        fake.stats().sessions_started <= 2,
        "one round of restarts, not one per overlay: {}",
        fake.stats().sessions_started
    );
    for id in &ids {
        assert_eq!(
            engine.overlay(*id).expect("overlay").state,
            OverlayState::SourceLost
        );
    }

    // Once the device holds, the next request brings everything back.
    fake.end_new_sessions(None);
    for id in &ids {
        let info = engine.reconnect_overlay(*id).expect("reconnect");
        assert_eq!(info.state, OverlayState::Live);
    }
    assert_eq!(
        fake.session_for(MONITOR).expect("one session").connected,
        ids
    );
    assert_eq!(fake.stats().live_sessions, 1);
}

#[test]
fn where_the_cursor_cannot_be_hidden_the_choice_costs_no_second_capture() {
    let (mut engine, fake) = setup();
    let mut capabilities = engine.capabilities();
    capabilities.can_hide_cursor = false;
    fake.set_capabilities(capabilities);

    let with_cursor = create(&mut engine, MONITOR);
    let request = CreateOverlay {
        show_cursor: Some(false),
        ..CreateOverlay::of(MONITOR)
    };
    let without = engine.create_overlay(&request).expect("create");
    assert!(!without.config.show_cursor, "the user's choice is kept");
    assert_eq!(
        fake.session_for(MONITOR).expect("one session").connected,
        vec![with_cursor.id, without.id]
    );

    patch(
        &mut engine,
        with_cursor.id,
        OverlayPatch {
            show_cursor: Some(false),
            ..Default::default()
        },
    );
    assert_eq!(fake.stats().sessions_started, 1);
}

#[test]
fn a_crop_is_limited_to_the_frames_the_capture_really_delivers() {
    let (mut engine, fake) = setup();
    // The window is listed as 1280x720 and captured as 1266x706.
    fake.set_captured_size(WINDOW, Size::new(1266, 706));
    let request = CreateOverlay {
        crop: Some(Rect::new(1256, 0, 24, 100)),
        ..CreateOverlay::of(WINDOW)
    };
    let overlay = engine.create_overlay(&request).expect("create");
    assert_eq!(overlay.source_size, Some(Size::new(1266, 706)));
    assert_eq!(overlay.config.crop, Some(Rect::new(1256, 0, 10, 100)));
    assert_eq!(
        fake.surface(overlay.id).expect("surface").spec.crop,
        overlay.config.crop
    );

    // The same crop sent later gets the same answer.
    let same = OverlayPatch {
        crop: Some(Some(Rect::new(1256, 0, 24, 100))),
        ..Default::default()
    };
    assert_eq!(
        patch(&mut engine, overlay.id, same).config.crop,
        overlay.config.crop
    );

    // A crop that only exists in the listed size shows the whole source instead.
    let request = CreateOverlay {
        crop: Some(Rect::new(1270, 0, 10, 100)),
        ..CreateOverlay::of(WINDOW)
    };
    let outside = engine.create_overlay(&request).expect("create");
    assert_eq!(outside.config.crop, None);
    assert_eq!(fake.surface(outside.id).expect("surface").spec.crop, None);
}

#[test]
fn a_lost_overlay_does_not_reconnect_to_another_applications_window() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    let event = fake.end_session(session_of(&fake, WINDOW), SessionEndReason::SourceClosed);
    engine.handle_event(event);

    // The system gives the id of the closed window to a window of another app.
    let mut sources = sample_sources();
    sources.windows[0].title = "Passwords".into();
    sources.windows[0].app_name = "Vault".into();
    sources.windows[0].app_key = "sample.vault".into();
    fake.set_sources(sources);

    for result in [
        engine.reconnect_overlay(overlay.id),
        engine.update_overlay(overlay.id, &retarget(WINDOW)),
    ] {
        assert_eq!(
            result,
            Err(EngineError::Backend(BackendError::SourceNotFound))
        );
    }
    let info = engine.overlay(overlay.id).expect("overlay");
    assert_eq!(info.state, OverlayState::SourceLost);
    assert_eq!(info.config.source.label.reveal(), "Sample video");
    assert_eq!(fake.stats().live_sessions, 0);

    // Choosing another source on purpose is still possible.
    assert_eq!(
        patch(&mut engine, overlay.id, retarget(MONITOR)).state,
        OverlayState::Live
    );
}

#[test]
fn reconnecting_refreshes_what_is_known_about_the_source() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    let event = fake.end_session(session_of(&fake, WINDOW), SessionEndReason::Failed);
    engine.handle_event(event);
    let mut sources = sample_sources();
    sources.windows[0].title = "Sample video, part 2".into();
    fake.set_sources(sources);

    let info = engine.reconnect_overlay(overlay.id).expect("reconnect");
    assert_eq!(info.state, OverlayState::Live);
    assert_eq!(info.config.source.label.reveal(), "Sample video, part 2");
}

// ------------------------------------------------- appearance and the view

#[test]
fn a_new_overlay_is_the_bare_picture_and_can_be_dressed() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, MONITOR);
    assert_eq!(overlay.config.style, OverlayStyle::default());
    assert_eq!(overlay.config.view, ViewSpec::default());
    assert!(overlay.config.snap && overlay.config.show_controls);
    assert!(!overlay.config.aspect_locked && !overlay.config.sensitive);

    let style = OverlayStyle {
        corner_radius: 12,
        border_width: 2,
        border_color: Color::rgba(255, 128, 0, 255),
        shadow: true,
        background: Color::rgba(0, 0, 0, 0),
    };
    let view = ViewSpec {
        fit: ContentFit::Cover,
        zoom_percent: 250,
        pan_x: -300,
        pan_y: 1000,
    };
    let dressed = patch(
        &mut engine,
        overlay.id,
        OverlayPatch {
            style: Some(style),
            view: Some(view),
            aspect_locked: Some(true),
            snap: Some(false),
            show_controls: Some(false),
            ..Default::default()
        },
    );
    assert_eq!((dressed.config.style, dressed.config.view), (style, view));
    let spec = fake.surface(overlay.id).expect("surface").spec;
    assert_eq!((spec.style, spec.view), (style, view));
    assert!(spec.aspect_locked && !spec.snap && !spec.show_controls);
    // Nothing of this needs another capture or changes its demand.
    assert_eq!(fake.stats().sessions_started, 1);
    assert_eq!(demand(&fake, MONITOR), Some(RefreshRate::Fps30));
}

#[test]
fn a_request_can_carry_the_whole_look_of_an_overlay() {
    let (mut engine, fake) = setup();
    let request = CreateOverlay {
        style: Some(OverlayStyle {
            corner_radius: 8,
            ..OverlayStyle::default()
        }),
        view: Some(ViewSpec {
            zoom_percent: 200,
            ..ViewSpec::default()
        }),
        aspect_locked: Some(true),
        snap: Some(false),
        show_controls: Some(false),
        sensitive: Some(true),
        ..CreateOverlay::of(WINDOW)
    };
    let overlay = engine.create_overlay(&request).expect("create");
    let spec = fake.surface(overlay.id).expect("surface").spec;
    assert_eq!(spec.style.corner_radius, 8);
    assert_eq!(spec.view.zoom_percent, 200);
    assert!(spec.aspect_locked && !spec.snap && !spec.show_controls);
    assert!(overlay.config.sensitive);
}

#[test]
fn a_look_out_of_range_is_rejected_and_changes_nothing() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, MONITOR);
    let cases = [
        (
            OverlayPatch {
                style: Some(OverlayStyle {
                    corner_radius: 65,
                    ..OverlayStyle::default()
                }),
                ..Default::default()
            },
            ConfigError::CornerRadiusOutOfRange,
        ),
        (
            OverlayPatch {
                style: Some(OverlayStyle {
                    border_width: 17,
                    ..OverlayStyle::default()
                }),
                ..Default::default()
            },
            ConfigError::BorderWidthOutOfRange,
        ),
        (
            OverlayPatch {
                view: Some(ViewSpec {
                    zoom_percent: 99,
                    ..ViewSpec::default()
                }),
                ..Default::default()
            },
            ConfigError::ZoomOutOfRange,
        ),
        (
            OverlayPatch {
                view: Some(ViewSpec {
                    pan_x: 1001,
                    ..ViewSpec::default()
                }),
                ..Default::default()
            },
            ConfigError::PanOutOfRange,
        ),
    ];
    for (bad, expected) in cases {
        assert_eq!(
            engine.update_overlay(overlay.id, &bad),
            Err(EngineError::Invalid(expected))
        );
    }
    assert_eq!(engine.overlay(overlay.id).expect("overlay"), overlay);
    assert_eq!(
        fake.surface(overlay.id).expect("surface").spec,
        overlay.config.surface_spec(false, false)
    );
}

// ------------------------------------------------------------ privacy mode

fn sensitive(sensitive: bool) -> OverlayPatch {
    OverlayPatch {
        sensitive: Some(sensitive),
        ..Default::default()
    }
}

#[test]
fn a_sensitive_overlay_is_kept_out_of_other_applications_captures() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    assert!(
        !fake
            .surface(overlay.id)
            .expect("surface")
            .spec
            .exclude_from_capture
    );
    let marked = patch(&mut engine, overlay.id, sensitive(true));
    // The user's own setting is not rewritten; the window is told.
    assert!(!marked.config.exclude_from_capture);
    assert!(
        fake.surface(overlay.id)
            .expect("surface")
            .spec
            .exclude_from_capture
    );
    assert_eq!(marked.state, OverlayState::Live);
    patch(&mut engine, overlay.id, sensitive(false));
    assert!(
        !fake
            .surface(overlay.id)
            .expect("surface")
            .spec
            .exclude_from_capture
    );
}

#[test]
fn privacy_mode_takes_sensitive_overlays_off_the_screen_and_brings_them_back() {
    let (mut engine, fake) = setup();
    let private = create(&mut engine, WINDOW);
    let public = create(&mut engine, WINDOW);
    patch(&mut engine, private.id, sensitive(true));
    let session = session_of(&fake, WINDOW);

    assert!(!engine.privacy_mode());
    assert!(engine.set_privacy_mode(true));
    assert!(engine.privacy_mode());
    let hidden = engine.overlay(private.id).expect("overlay");
    assert_eq!(hidden.state, OverlayState::Hidden);
    assert!(hidden.hidden_by_privacy_mode);
    assert!(hidden.config.visible, "the user's own choice is kept");
    assert!(!fake.surface(private.id).expect("surface").spec.visible);
    let other = engine.overlay(public.id).expect("overlay");
    assert_eq!(other.state, OverlayState::Live);
    assert!(!other.hidden_by_privacy_mode);

    // A hidden overlay draws nothing.
    fake.deliver_frames(session, Duration::ZERO, SECOND, SOURCE_60);
    assert_eq!(presented(&fake, private.id), 0);
    assert!(presented(&fake, public.id) > 0);

    // Switching it on again changes nothing.
    assert!(!engine.set_privacy_mode(true));

    assert!(engine.set_privacy_mode(false));
    let back = engine.overlay(private.id).expect("overlay");
    assert_eq!(back.state, OverlayState::Live);
    assert!(!back.hidden_by_privacy_mode);
    assert!(fake.surface(private.id).expect("surface").spec.visible);
}

#[test]
fn a_capture_only_sensitive_overlays_watch_rests_during_privacy_mode() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, MONITOR);
    patch(&mut engine, overlay.id, sensitive(true));
    assert_eq!(demand(&fake, MONITOR), Some(RefreshRate::Fps30));
    engine.set_privacy_mode(true);
    assert_eq!(demand(&fake, MONITOR), None);
    assert_eq!(fake.stats().live_sessions, 1, "the capture is not ended");
    engine.set_privacy_mode(false);
    assert_eq!(demand(&fake, MONITOR), Some(RefreshRate::Fps30));
    assert_eq!(fake.stats().sessions_started, 1);
}

#[test]
fn privacy_mode_also_covers_overlays_made_or_marked_while_it_is_on() {
    let (mut engine, fake) = setup();
    engine.set_privacy_mode(true);
    let request = CreateOverlay {
        sensitive: Some(true),
        ..CreateOverlay::of(WINDOW)
    };
    let born_hidden = engine.create_overlay(&request).expect("create");
    assert_eq!(born_hidden.state, OverlayState::Hidden);
    assert!(born_hidden.hidden_by_privacy_mode);
    assert!(!fake.surface(born_hidden.id).expect("surface").spec.visible);
    assert_eq!(demand(&fake, WINDOW), None);

    let later = create(&mut engine, WINDOW);
    assert_eq!(later.state, OverlayState::Live);
    let marked = patch(&mut engine, later.id, sensitive(true));
    assert_eq!(marked.state, OverlayState::Hidden);
    let unmarked = patch(&mut engine, later.id, sensitive(false));
    assert_eq!(unmarked.state, OverlayState::Live);
    assert!(fake.surface(later.id).expect("surface").spec.visible);
}

#[test]
fn an_overlay_the_user_hid_stays_hidden_when_privacy_mode_ends() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    patch(&mut engine, overlay.id, sensitive(true));
    patch(&mut engine, overlay.id, hide());
    // Nothing to do for an overlay that is hidden already.
    assert!(!engine.set_privacy_mode(true));
    let info = engine.overlay(overlay.id).expect("overlay");
    assert!(!info.hidden_by_privacy_mode);
    assert!(!engine.set_privacy_mode(false));
    assert_eq!(
        engine.overlay(overlay.id).expect("overlay").state,
        OverlayState::Hidden
    );
    assert!(!fake.surface(overlay.id).expect("surface").spec.visible);
}

#[test]
fn privacy_mode_hides_what_it_can_when_a_window_refuses() {
    let (mut engine, fake) = setup();
    let first = create(&mut engine, WINDOW);
    let second = create(&mut engine, MONITOR);
    patch(&mut engine, first.id, sensitive(true));
    patch(&mut engine, second.id, sensitive(true));
    // The window refuses, also when asked a second time.
    fake.fail_next(FakeCall::Apply, BackendError::Failed("busy".into()));
    fake.fail_next(FakeCall::Apply, BackendError::Failed("busy".into()));
    assert!(engine.set_privacy_mode(true));
    assert!(!fake.surface(second.id).expect("surface").spec.visible);
    assert!(
        engine
            .overlay(second.id)
            .expect("overlay")
            .hidden_by_privacy_mode
    );
    // What is still on the screen is not reported as hidden.
    assert!(fake.surface(first.id).expect("surface").spec.visible);
    assert!(!engine.privacy_mode_settled());
    let refused = engine.overlay(first.id).expect("overlay");
    assert!(!refused.hidden_by_privacy_mode);
    assert!(refused.config.visible);
    // Asking for the mode again tries the window again.
    assert!(engine.set_privacy_mode(true));
    assert!(engine.privacy_mode_settled());
    assert!(!fake.surface(first.id).expect("surface").spec.visible);
    assert!(
        engine
            .overlay(first.id)
            .expect("overlay")
            .hidden_by_privacy_mode
    );
}

#[test]
fn a_window_that_panics_does_not_keep_the_others_on_the_screen() {
    let (mut engine, fake) = setup();
    let overlays = [WINDOW, MONITOR].map(|target| create(&mut engine, target).id);
    for id in overlays {
        patch(&mut engine, id, sensitive(true));
    }
    let on_screen =
        |fake: &FakeHandle| overlays.map(|id| fake.surface(id).expect("surface").spec.visible);
    // It panics, and refuses when it is asked a second time.
    fake.panic_next(FakeCall::Apply);
    fake.fail_next(FakeCall::Apply, BackendError::Failed("busy".into()));
    assert!(engine.set_privacy_mode(true));
    assert_eq!(on_screen(&fake), [true, false]);
    assert!(!engine.privacy_mode_settled());
    // Still broken, but other overlays can be changed.
    fake.panic_next(FakeCall::Apply);
    patch(&mut engine, overlays[1], rate(RefreshRate::Fps60));
    assert_eq!(on_screen(&fake), [true, false]);
    assert!(engine.set_privacy_mode(true));
    assert_eq!(on_screen(&fake), [false, false]);
}

#[test]
fn a_change_of_source_that_panics_leaves_the_overlay_on_the_old_one() {
    for call in [FakeCall::Disconnect, FakeCall::Apply, FakeCall::Connect] {
        let (mut engine, fake) = setup();
        let overlay = create(&mut engine, WINDOW);
        fake.panic_next(call);
        let moved = OverlayPatch {
            target: Some(MONITOR),
            ..Default::default()
        };
        assert!(engine.update_overlay(overlay.id, &moved).is_err());
        let info = engine.overlay(overlay.id).expect("overlay");
        assert_eq!(
            (info.config.source.target, info.state),
            (WINDOW, OverlayState::Live)
        );
        let old = fake.session_for(WINDOW).expect("session").id;
        assert_eq!(
            fake.surface(overlay.id).expect("surface").session,
            Some(old)
        );
        assert_eq!(fake.stats().live_sessions, 1, "{call:?}");
        engine.close_overlay(overlay.id).expect("close");
        assert_eq!(fake.stats().live_sessions, 0, "{call:?}");
    }
}

#[test]
fn an_overlay_never_returns_to_its_old_source_with_the_look_for_the_new_one() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    let cropped = OverlayPatch {
        crop: Some(Some(Rect::new(0, 0, 200, 100))),
        ..Default::default()
    };
    patch(&mut engine, overlay.id, cropped);
    // The new source fails, and then the window does not take its old
    // description back, whose crop hides something.
    fake.panic_next(FakeCall::Connect);
    let moved = OverlayPatch {
        target: Some(MONITOR),
        crop: Some(None),
        ..Default::default()
    };
    fake.fail_after(FakeCall::Apply, 1, BackendError::Failed("busy".into()));
    fake.fail_next(FakeCall::Apply, BackendError::Failed("still busy".into()));
    assert!(engine.update_overlay(overlay.id, &moved).is_err());
    let info = engine.overlay(overlay.id).expect("overlay");
    assert_eq!(info.state, OverlayState::SourceLost);
    assert_eq!(fake.surface(overlay.id).expect("surface").session, None);
    assert_eq!(fake.stats().live_sessions, 0);
    // Coming back brings the crop along.
    engine.reconnect_overlay(overlay.id).expect("reconnect");
    let surface = fake.surface(overlay.id).expect("surface");
    assert_eq!(surface.spec.crop, Some(Rect::new(0, 0, 200, 100)));
}

#[test]
fn a_half_changed_window_is_taken_off_its_source_and_put_right_later() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    patch(&mut engine, overlay.id, sensitive(true));
    engine.set_privacy_mode(true);
    // One refusal on the way back costs nothing.
    fake.panic_next(FakeCall::Apply);
    fake.fail_next(FakeCall::Apply, BackendError::Failed("busy".into()));
    assert!(
        engine
            .update_overlay(overlay.id, &sensitive(false))
            .is_err()
    );
    assert_eq!(
        engine.overlay(overlay.id).expect("overlay").lost_reason,
        None
    );

    // Two do, and here the window cannot even be hidden.
    fake.panic_next(FakeCall::Apply);
    refuse_and_stay_half_changed(&fake);
    assert!(
        engine
            .update_overlay(overlay.id, &sensitive(false))
            .is_err()
    );
    let info = engine.overlay(overlay.id).expect("overlay");
    assert_eq!(info.lost_reason, Some(SessionEndReason::Failed));
    assert!(!info.hidden_by_privacy_mode, "nobody knows");
    assert!(!engine.privacy_mode_settled());
    assert_eq!(fake.stats().live_sessions, 0);
    engine.set_privacy_mode(true);
    assert!(engine.privacy_mode_settled());
    assert!(!fake.surface(overlay.id).expect("surface").spec.visible);
}

/// The window refuses the next change and to go back, both times it is asked.
fn refuse_and_stay_half_changed(fake: &FakeHandle) {
    for _ in 0..3 {
        fake.fail_next(FakeCall::Apply, BackendError::Failed("busy".into()));
    }
}

#[test]
fn a_window_that_stays_half_changed_is_hidden_until_its_source_is_back() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    let cropped = OverlayPatch {
        crop: Some(Some(Rect::new(0, 0, 200, 100))),
        ..Default::default()
    };
    // More often than a capture may fail in a row: this is no such failure.
    for _ in 0..5 {
        refuse_and_stay_half_changed(&fake);
        assert!(engine.update_overlay(overlay.id, &cropped).is_err());
        let info = engine.overlay(overlay.id).expect("overlay");
        assert_eq!(info.state, OverlayState::SourceLost);
        // Its last picture may show too much.
        assert!(!fake.surface(overlay.id).expect("surface").spec.visible);
        assert!(engine.recover());
        assert_eq!(engine.overlay(overlay.id), Ok(overlay.clone()));
        assert!(fake.surface(overlay.id).expect("surface").spec.visible);
    }
}

#[test]
fn a_capture_the_system_ended_is_not_started_again_after_a_refused_change() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    let session = fake.session_for(WINDOW).expect("session").id;
    // The news is still on its way.
    fake.end_session_silently(session, SessionEndReason::StoppedBySystem);
    fake.fail_next(FakeCall::StartSession, BackendError::Failed("no".into()));
    refuse_and_stay_half_changed(&fake);
    let _ = engine.update_overlay(overlay.id, &hide());
    let info = engine.overlay(overlay.id).expect("overlay");
    assert_eq!(info.lost_reason, Some(SessionEndReason::StoppedBySystem));
    assert!(!info.looks_for_source);
}

#[test]
fn privacy_mode_also_reaches_a_window_that_is_only_thought_to_be_hidden() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    patch(&mut engine, overlay.id, sensitive(true));
    patch(&mut engine, overlay.id, hide());
    refuse_and_stay_half_changed(&fake);
    fake.fail_next(FakeCall::Apply, BackendError::Failed("still busy".into()));
    let show = OverlayPatch {
        visible: Some(true),
        ..Default::default()
    };
    assert!(engine.update_overlay(overlay.id, &show).is_err());
    assert!(!engine.privacy_mode_settled());
    let asked = fake.surface(overlay.id).expect("surface").applied_while_on;
    engine.set_privacy_mode(true);
    assert!(engine.privacy_mode_settled());
    let now = fake.surface(overlay.id).expect("surface").applied_while_on;
    assert_eq!(now.len(), asked.len() + 1);
}

#[test]
fn a_refused_press_on_a_control_that_puts_something_else_right_is_news() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    // Something from before is still to be put right, and is with the press.
    patch(&mut engine, overlay.id, sensitive(true));
    fake.fail_next(FakeCall::Apply, BackendError::Failed("busy".into()));
    fake.fail_next(FakeCall::Apply, BackendError::Failed("busy".into()));
    engine.set_privacy_mode(true);
    let press = BackendEvent::ControlPressed {
        overlay: overlay.id,
        control: OverlayControl::EnableClickThrough,
    };
    fake.fail_after(FakeCall::Apply, 1, BackendError::Failed("busy".into()));
    assert!(engine.handle_event(press));
    assert!(
        engine
            .overlay(overlay.id)
            .expect("overlay")
            .hidden_by_privacy_mode
    );
}

#[test]
fn an_overlay_that_was_hidden_since_does_not_count_as_refusing() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    patch(&mut engine, overlay.id, sensitive(true));
    // Refused twice by the switch and once more before the next change.
    for _ in 0..3 {
        fake.fail_next(FakeCall::Apply, BackendError::Failed("busy".into()));
    }
    assert!(engine.set_privacy_mode(true));
    assert!(!engine.privacy_mode_settled());
    patch(&mut engine, overlay.id, hide());
    assert!(engine.privacy_mode_settled());
    assert!(!fake.surface(overlay.id).expect("surface").spec.visible);
}

#[test]
fn a_window_that_refuses_privacy_mode_once_is_asked_again_at_once() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    patch(&mut engine, overlay.id, sensitive(true));
    fake.fail_next(FakeCall::Apply, BackendError::Failed("busy".into()));
    assert!(engine.set_privacy_mode(true));
    assert!(engine.privacy_mode_settled());
    assert!(!fake.surface(overlay.id).expect("surface").spec.visible);
}

#[test]
fn a_window_that_refused_privacy_mode_is_hidden_with_the_next_change() {
    let (mut engine, fake) = setup();
    let first = create(&mut engine, WINDOW);
    let second = create(&mut engine, MONITOR);
    patch(&mut engine, first.id, sensitive(true));
    fake.fail_next(FakeCall::Apply, BackendError::Failed("busy".into()));
    fake.fail_next(FakeCall::Apply, BackendError::Failed("busy".into()));
    engine.set_privacy_mode(true);
    assert!(fake.surface(first.id).expect("surface").spec.visible);
    // Any change, also to another overlay, is a chance to try again.
    patch(&mut engine, second.id, rate(RefreshRate::Fps60));
    assert!(!fake.surface(first.id).expect("surface").spec.visible);
    assert!(engine.privacy_mode_settled());
}

// ------------------------------------------------- the user's own hands

#[test]
fn a_press_on_a_floating_control_does_what_the_control_stands_for() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    let press = |control| BackendEvent::ControlPressed {
        overlay: overlay.id,
        control,
    };

    assert!(engine.handle_event(press(OverlayControl::ToggleFrozen)));
    assert_eq!(
        engine.overlay(overlay.id).expect("overlay").state,
        OverlayState::Frozen
    );
    assert!(fake.surface(overlay.id).expect("surface").spec.frozen);
    assert!(engine.handle_event(press(OverlayControl::ToggleFrozen)));
    assert_eq!(
        engine.overlay(overlay.id).expect("overlay").state,
        OverlayState::Live
    );

    assert!(engine.handle_event(press(OverlayControl::EnableClickThrough)));
    assert!(
        engine
            .overlay(overlay.id)
            .expect("overlay")
            .config
            .click_through
    );
    assert!(
        fake.surface(overlay.id)
            .expect("surface")
            .spec
            .click_through
    );

    assert!(engine.handle_event(press(OverlayControl::Close)));
    nothing_left(&engine, &fake);
    // A press that was still on its way when the overlay closed.
    assert!(!engine.handle_event(press(OverlayControl::ToggleFrozen)));
    assert!(!engine.handle_event(press(OverlayControl::Close)));
}

#[test]
fn overlays_left_on_a_monitor_that_is_gone_come_back_on_screen() {
    let (mut engine, fake) = setup();
    let request = |frame| CreateOverlay {
        frame: Some(frame),
        ..CreateOverlay::of(WINDOW)
    };
    let stays = engine
        .create_overlay(&request(Rect::new(100, 100, 400, 300)))
        .expect("create");
    let stranded = engine
        .create_overlay(&request(Rect::new(2500, 300, 400, 300)))
        .expect("create");
    assert!(
        !engine.bring_on_screen().expect("monitors"),
        "all reachable"
    );

    // The second monitor is unplugged.
    let mut sources = sample_sources();
    sources.monitors.truncate(1);
    fake.set_sources(sources);
    assert!(engine.bring_on_screen().expect("monitors"));
    let moved = engine.overlay(stranded.id).expect("overlay").config.frame;
    assert_eq!(moved, Rect::new(1520, 300, 400, 300));
    assert_eq!(
        fake.surface(stranded.id).expect("surface").spec.frame,
        moved
    );
    assert_eq!(
        engine.overlay(stays.id).expect("overlay").config.frame,
        Rect::new(100, 100, 400, 300)
    );
    assert!(!engine.bring_on_screen().expect("monitors"));
}

#[test]
fn an_overlay_behind_the_taskbar_comes_back_into_the_free_part_of_its_monitor() {
    let (mut engine, fake) = setup();
    // One monitor whose lowest 40 pixels belong to the taskbar.
    fake.set_desktop_layout(Some(DesktopLayout::from_pixels([(
        1,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1040),
        100,
        true,
    )])));
    let request = |frame| CreateOverlay {
        frame: Some(frame),
        ..CreateOverlay::of(WINDOW)
    };
    // Only its top edge shows above the taskbar.
    let buried = engine
        .create_overlay(&request(Rect::new(200, 1030, 400, 300)))
        .expect("create");
    assert!(engine.bring_on_screen().expect("layout"));
    assert_eq!(
        engine.overlay(buried.id).expect("overlay").config.frame,
        Rect::new(200, 740, 400, 300)
    );
}

#[test]
fn overlays_come_back_on_screen_without_the_permission_to_capture() {
    let (mut engine, fake) = setup();
    let request = CreateOverlay {
        frame: Some(Rect::new(9000, 300, 400, 300)),
        ..CreateOverlay::of(WINDOW)
    };
    let stranded = engine.create_overlay(&request).expect("create");
    fake.set_desktop_layout(Some(DesktopLayout::from_pixels([(
        1,
        Rect::new(0, 0, 1920, 1080),
        Rect::new(0, 0, 1920, 1080),
        100,
        true,
    )])));
    // The list of sources cannot be read, the desktop can.
    fake.set_permission(PermissionState::Denied);
    assert!(engine.bring_on_screen().expect("layout"));
    assert_eq!(
        engine.overlay(stranded.id).expect("overlay").config.frame,
        Rect::new(1520, 300, 400, 300)
    );
}

// ------------------------------------------------- interactive mode

fn interactive(on: bool) -> OverlayPatch {
    OverlayPatch {
        interactive: Some(on),
        ..Default::default()
    }
}

fn click_through(on: bool) -> OverlayPatch {
    OverlayPatch {
        click_through: Some(on),
        ..Default::default()
    }
}

fn refused(overlay: OverlayId, refused: Option<InputRefusal>) -> BackendEvent {
    BackendEvent::InputOutcome { overlay, refused }
}

#[test]
fn an_overlay_is_interactive_only_after_the_user_said_so() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    assert!(!overlay.interactive);
    assert!(!fake.surface(overlay.id).expect("surface").spec.interactive);

    let on = patch(&mut engine, overlay.id, interactive(true));
    assert!(on.interactive);
    assert!(fake.surface(overlay.id).expect("surface").spec.interactive);
    // An unrelated change, a freeze and privacy mode leave it on.
    patch(&mut engine, overlay.id, rate(RefreshRate::Fps60));
    patch(&mut engine, overlay.id, sensitive(true));
    engine.set_privacy_mode(true);
    engine.set_privacy_mode(false);
    assert!(patch(&mut engine, overlay.id, freeze(true)).interactive);
    assert!(fake.surface(overlay.id).expect("surface").spec.interactive);

    let off = patch(&mut engine, overlay.id, interactive(false));
    assert!(!off.interactive);
    assert!(!fake.surface(overlay.id).expect("surface").spec.interactive);
}

#[test]
fn interactive_mode_is_not_part_of_what_is_saved() {
    let (mut engine, _) = setup();
    let overlay = create(&mut engine, WINDOW);
    let on = patch(&mut engine, overlay.id, interactive(true));
    assert_eq!(on.config, overlay.config);
}

#[test]
fn interactive_and_click_through_replace_each_other() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    patch(&mut engine, overlay.id, click_through(true));
    let on = patch(&mut engine, overlay.id, interactive(true));
    assert!(on.interactive && !on.config.click_through);
    let spec = fake.surface(overlay.id).expect("surface").spec;
    assert!(spec.interactive && !spec.click_through);

    let through = patch(&mut engine, overlay.id, click_through(true));
    assert!(!through.interactive && through.config.click_through);
    let spec = fake.surface(overlay.id).expect("surface").spec;
    assert!(!spec.interactive && spec.click_through);

    let both = OverlayPatch {
        interactive: Some(true),
        ..click_through(true)
    };
    assert_eq!(
        engine.update_overlay(overlay.id, &both),
        Err(ConfigError::InteractiveAndClickThrough.into())
    );
    assert_eq!(engine.overlay(overlay.id), Ok(through));
}

#[test]
fn interactive_mode_needs_a_system_a_permission_and_a_source() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);

    fake.set_input_permission(PermissionState::Denied);
    assert_eq!(
        engine.update_overlay(overlay.id, &interactive(true)),
        Err(BackendError::InputPermissionDenied.into())
    );
    assert_eq!(engine.overlay(overlay.id), Ok(overlay.clone()));
    fake.set_input_permission(PermissionState::Granted);

    let capabilities = engine.capabilities();
    fake.set_capabilities(ulo_core::engine::BackendCapabilities {
        can_forward_input: false,
        ..capabilities
    });
    assert_eq!(
        engine.update_overlay(overlay.id, &interactive(true)),
        Err(ConfigError::InteractiveUnsupported.into())
    );
    fake.set_capabilities(capabilities);

    patch(&mut engine, overlay.id, interactive(true));
    // Without the permission it can still be turned off, and other things
    // can still be changed.
    fake.set_input_permission(PermissionState::Denied);
    assert!(patch(&mut engine, overlay.id, rate(RefreshRate::Fps60)).interactive);
    assert!(!patch(&mut engine, overlay.id, interactive(false)).interactive);
    fake.set_input_permission(PermissionState::Granted);

    let session = fake.session_for(WINDOW).expect("session").id;
    engine.handle_event(fake.end_session(session, SessionEndReason::SourceClosed));
    assert_eq!(
        engine.update_overlay(overlay.id, &interactive(true)),
        Err(ConfigError::InteractiveWithoutSource.into())
    );
}

#[test]
fn a_lost_source_ends_interactive_mode_for_good() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    patch(&mut engine, overlay.id, interactive(true));
    let session = fake.session_for(WINDOW).expect("session").id;
    engine.handle_event(fake.end_session(session, SessionEndReason::SourceClosed));
    assert!(!engine.overlay(overlay.id).expect("overlay").interactive);
    assert!(!fake.surface(overlay.id).expect("surface").spec.interactive);
    // The source is back. Whether to click into it is a new question.
    let back = engine.reconnect_overlay(overlay.id).expect("reconnect");
    assert_eq!(back.state, OverlayState::Live);
    assert!(!back.interactive);
}

#[test]
fn a_capture_that_restarts_after_device_loss_keeps_interactive_mode() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    patch(&mut engine, overlay.id, interactive(true));
    let session = fake.session_for(WINDOW).expect("session").id;
    engine.handle_event(fake.end_session(session, SessionEndReason::DeviceLost));
    let after = engine.overlay(overlay.id).expect("overlay");
    assert_eq!(after.state, OverlayState::Live);
    assert!(after.interactive);
    assert!(fake.surface(overlay.id).expect("surface").spec.interactive);
}

#[test]
fn another_source_ends_interactive_mode_unless_asked_for_again() {
    let (mut engine, _) = setup();
    let overlay = create(&mut engine, WINDOW);
    patch(&mut engine, overlay.id, interactive(true));
    // The source it already has is not another one.
    assert!(patch(&mut engine, overlay.id, retarget(WINDOW)).interactive);
    assert!(!patch(&mut engine, overlay.id, retarget(MONITOR)).interactive);
    let asked = OverlayPatch {
        interactive: Some(true),
        ..retarget(WINDOW)
    };
    assert!(patch(&mut engine, overlay.id, asked).interactive);
}

#[test]
fn a_refused_input_is_shown_until_one_is_taken() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    let id = overlay.id;
    let elevated = Some(InputRefusal::Elevated);
    // Interactive mode ended while the news was on its way.
    assert!(!engine.handle_event(refused(id, elevated)));

    patch(&mut engine, id, interactive(true));
    assert!(!engine.handle_event(refused(id, None)), "nothing new");
    assert!(engine.handle_event(refused(id, elevated)));
    assert!(!engine.handle_event(refused(id, elevated)), "nothing new");
    assert_eq!(engine.overlay(id).expect("overlay").input_refused, elevated);
    assert!(fake.surface(id).expect("surface").spec.input_refused);

    assert!(engine.handle_event(refused(id, None)));
    assert_eq!(engine.overlay(id).expect("overlay").input_refused, None);
    assert!(!fake.surface(id).expect("surface").spec.input_refused);

    // Turning the mode off forgets it.
    engine.handle_event(refused(id, elevated));
    patch(&mut engine, id, interactive(false));
    let on = patch(&mut engine, id, interactive(true));
    assert_eq!(on.input_refused, None);
    engine.close_overlay(id).expect("close");
    assert!(!engine.handle_event(refused(id, elevated)));
}

#[test]
fn the_control_on_the_overlay_ends_interactive_mode() {
    let (mut engine, _) = setup();
    let overlay = create(&mut engine, WINDOW);
    patch(&mut engine, overlay.id, interactive(true));
    assert!(engine.handle_event(BackendEvent::ControlPressed {
        overlay: overlay.id,
        control: OverlayControl::LeaveInteractive,
    }));
    let after = engine.overlay(overlay.id).expect("overlay");
    assert!(!after.interactive && !after.config.click_through);
}

#[test]
fn a_failed_change_leaves_interactive_mode_as_it_was() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    fake.fail_next(FakeCall::Apply, BackendError::Failed("busy".into()));
    engine
        .update_overlay(overlay.id, &interactive(true))
        .expect_err("the window did not answer");
    assert!(!engine.overlay(overlay.id).expect("overlay").interactive);
    assert!(!fake.surface(overlay.id).expect("surface").spec.interactive);

    patch(&mut engine, overlay.id, interactive(true));
    fake.fail_next(FakeCall::StartSession, BackendError::SourceRefused);
    engine
        .update_overlay(overlay.id, &retarget(MONITOR))
        .expect_err("refused");
    assert!(engine.overlay(overlay.id).expect("overlay").interactive);
    assert!(fake.surface(overlay.id).expect("surface").spec.interactive);
}

#[test]
fn interactive_mode_can_only_be_turned_on_in_pro() {
    let (mut engine, fake) = setup();
    engine.set_plan(Tier::Free.capabilities());
    let overlay = create(&mut engine, WINDOW);
    // The version comes first: nobody is sent to the system's permission
    // for something they cannot use.
    fake.set_input_permission(PermissionState::Denied);
    assert_eq!(
        engine.update_overlay(overlay.id, &interactive(true)),
        Err(EngineError::NeedsPro(NeedsPro::Feature(
            Feature::InteractiveMode
        )))
    );
    assert_eq!(engine.overlay(overlay.id), Ok(overlay.clone()));
    fake.set_input_permission(PermissionState::Granted);

    engine.set_plan(Tier::Pro.capabilities());
    assert!(patch(&mut engine, overlay.id, interactive(true)).interactive);
    // Without the license it stays on until it is turned off.
    engine.set_plan(Tier::Free.capabilities());
    assert!(fake.surface(overlay.id).expect("surface").spec.interactive);
    assert!(patch(&mut engine, overlay.id, interactive(true)).interactive);
    assert!(patch(&mut engine, overlay.id, rate(RefreshRate::Fps60)).interactive);
    assert!(!patch(&mut engine, overlay.id, interactive(false)).interactive);
    engine
        .update_overlay(overlay.id, &interactive(true))
        .expect_err("not again");
}

#[test]
fn the_preview_of_a_capture_is_never_interactive() {
    let (mut engine, _) = setup();
    let request = CreateOverlay {
        preview: Some(true),
        ..CreateOverlay::of(WINDOW)
    };
    let preview = engine.create_overlay(&request).expect("preview");
    assert_eq!(
        engine.update_overlay(preview.id, &interactive(true)),
        Err(ConfigError::InteractiveUnsupported.into())
    );
}

// -------------------------------------------- the user's version of the app

#[test]
fn the_free_version_limits_the_users_overlays_but_not_the_preview() {
    let (mut engine, fake) = setup();
    engine.set_plan(Tier::Free.capabilities());
    let preview = |target| CreateOverlay {
        preview: Some(true),
        ..CreateOverlay::of(target)
    };
    let first = engine.create_overlay(&preview(MONITOR)).expect("preview");
    let overlay = create(&mut engine, WINDOW);
    assert!(first.preview && !overlay.preview);

    let refused = engine
        .create_overlay(&CreateOverlay::of(WINDOW))
        .expect_err("a second overlay");
    assert_eq!(refused, EngineError::NeedsPro(NeedsPro::MoreOverlays(1)));

    // There is one preview at a time, and it can move from source to source.
    let second = engine.create_overlay(&preview(WINDOW)).expect("preview");
    assert_eq!(
        engine.overlay(first.id).expect_err("closed"),
        EngineError::NotFound(first.id)
    );
    patch(&mut engine, second.id, retarget(MONITOR));
    assert_eq!(fake.stats().live_surfaces, 2);

    engine.close_overlay(overlay.id).expect("close");
    create(&mut engine, WINDOW);
}

#[test]
fn a_refused_change_leaves_the_overlay_alone() {
    let (mut engine, fake) = setup();
    engine.set_plan(Tier::Free.capabilities());
    let overlay = create(&mut engine, WINDOW);
    let before = fake.surface(overlay.id).expect("surface").spec;
    let zoom = OverlayPatch {
        opacity_percent: Some(50),
        view: Some(ViewSpec {
            zoom_percent: 200,
            ..ViewSpec::default()
        }),
        ..Default::default()
    };
    assert!(matches!(
        engine.update_overlay(overlay.id, &zoom),
        Err(EngineError::NeedsPro(_))
    ));
    assert_eq!(engine.overlay(overlay.id), Ok(overlay.clone()));
    assert_eq!(fake.surface(overlay.id).expect("surface").spec, before);

    engine.set_plan(Tier::Pro.capabilities());
    let zoomed = patch(&mut engine, overlay.id, zoom);
    assert_eq!(zoomed.config.view.zoom_percent, 200);
}

#[test]
fn snapping_follows_the_settings_and_the_users_version_at_once() {
    let (mut engine, fake) = setup();
    let overlay = create(&mut engine, WINDOW);
    let private = create(&mut engine, WINDOW);
    patch(
        &mut engine,
        private.id,
        OverlayPatch {
            snap: Some(false),
            ..Default::default()
        },
    );
    let snaps = |id| {
        let spec = fake.surface(id).expect("surface").spec;
        spec.snap.then_some(spec.snap_distance)
    };
    assert_eq!(snaps(overlay.id), Some(12));

    let with = |snap_distance| EngineSettings {
        snap_distance,
        ..EngineSettings::default()
    };
    engine.apply_settings(with(Some(40)));
    assert_eq!(snaps(overlay.id), Some(40));
    engine.set_plan(Tier::Free.capabilities());
    assert_eq!(snaps(overlay.id), None);
    // Another change to the overlay does not bring it back.
    patch(&mut engine, overlay.id, hide());
    assert_eq!(snaps(overlay.id), None);
    assert!(engine.overlay(overlay.id).expect("overlay").config.snap);
    engine.set_plan(Tier::Pro.capabilities());
    assert_eq!(snaps(overlay.id), Some(40));
    engine.apply_settings(with(None));
    assert_eq!(snaps(overlay.id), None);
    engine.apply_settings(with(Some(12)));
    assert_eq!(snaps(private.id), None, "an overlay's own choice stays");
}

#[test]
fn a_new_overlay_snaps_by_the_settings() {
    let (mut engine, fake) = setup();
    engine.apply_settings(EngineSettings {
        snap_distance: Some(25),
        ..EngineSettings::default()
    });
    let overlay = create(&mut engine, WINDOW);
    assert_eq!(
        fake.surface(overlay.id)
            .expect("surface")
            .spec
            .snap_distance,
        25
    );
}

#[test]
fn the_free_version_can_reconnect_a_region_that_no_longer_fits_its_monitor() {
    let (mut engine, fake) = setup();
    engine.set_plan(Tier::Free.capabilities());
    let request = CreateOverlay {
        crop: Some(Rect::new(1500, 900, 300, 100)),
        ..CreateOverlay::of(MONITOR)
    };
    let region = engine.create_overlay(&request).expect("region");
    let session = fake.session_for(MONITOR).expect("session").id;
    engine.handle_event(fake.end_session(session, SessionEndReason::SourceClosed));
    let mut sources = sample_sources();
    for monitor in &mut sources.monitors {
        monitor.bounds.width = 1280;
        monitor.bounds.height = 720;
    }
    fake.set_sources(sources);
    // Not by itself: all of the monitor is more than was chosen.
    engine
        .reconnect_overlay(region.id)
        .expect_err("only the user can say so");
    let again = engine
        .reconnect_overlay_to(region.id, MONITOR)
        .expect("reconnect");
    assert_eq!(again.config.crop, None);
}
