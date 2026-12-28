//! The capture engine on the real Windows backend: overlays are created,
//! changed and closed through `ulo_core::engine::Engine`, exactly as the app
//! does it, and the windows and pictures are read back from the system.
//!
//! These tests need a desktop session with Windows Graphics Capture, which
//! the CI runner has.
#![cfg(windows)]

mod support;

use std::io::Write;
use std::time::{Duration, Instant};

use support::rig::{PATIENCE, Rig, capture_available, window_request};
use support::{SOURCE_COLOR, SourceWindow};
use ulo_core::engine::{
    BackendError, CaptureTarget, CreateOverlay, EngineError, OverlayPatch, OverlayState,
    SessionEndReason,
};
use ulo_core::{Rect, RefreshRate};

const FRAME: Rect = Rect::new(600, 60, 240, 180);

fn frame_at(index: i32) -> Rect {
    Rect::new(600 + index * 20, 60 + index * 20, 240, 180)
}

#[test]
fn overlays_of_one_source_share_one_session_and_everything_is_released() {
    if !capture_available() {
        return;
    }
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    assert!(
        !rig.stats().has_device,
        "nothing is created before it is needed"
    );

    let ids: Vec<_> = (0..3)
        .map(|index| rig.overlay_of(&window, frame_at(index)).id)
        .collect();
    assert_eq!(rig.engine.stats().sessions, 1);
    let stats = rig.stats();
    assert_eq!(
        (
            stats.live_sessions,
            stats.sessions_started,
            stats.live_surfaces
        ),
        (1, 1, 3)
    );

    let all_show_the_source = rig.wait_until(
        PATIENCE,
        || window.repaint(),
        |rig| ids.iter().all(|id| rig.shows(*id, SOURCE_COLOR)),
    );
    assert!(
        all_show_the_source,
        "every overlay shows the captured window"
    );
    for id in &ids {
        assert_eq!(
            rig.engine.overlay(*id).expect("overlay").state,
            OverlayState::Live
        );
    }

    assert_eq!(rig.engine.close_all(), 3);
    let stats = rig.stats();
    assert_eq!(rig.engine.stats().sessions, 0);
    assert_eq!(
        (
            stats.live_sessions,
            stats.live_surfaces,
            stats.pooled_surfaces
        ),
        (0, 0, 3),
        "the capture is stopped and the windows wait in the pool"
    );
    assert_eq!(stats.sessions_started, 1);
    assert_eq!(stats.surfaces_built, 3);

    // The next overlays take the pooled windows, and start without a picture.
    let again = rig.overlay_of(&window, FRAME).id;
    let stats = rig.stats();
    assert_eq!((stats.surfaces_built, stats.pooled_surfaces), (3, 2));
    assert_eq!(rig.probe(again).frame, FRAME);
    assert!(rig.probe(again).visible);
    let shown = rig.wait_until(
        PATIENCE,
        || window.repaint(),
        |rig| rig.shows(again, SOURCE_COLOR),
    );
    assert!(shown, "a reused window shows its new source");
}

#[test]
fn a_reused_window_shows_nothing_of_the_overlay_before_it() {
    if !capture_available() {
        return;
    }
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let first = rig.overlay_of(&window, FRAME).id;
    assert!(rig.wait_until(
        PATIENCE,
        || window.repaint(),
        |rig| rig.shows(first, SOURCE_COLOR)
    ));
    let native = rig.probe(first).native_window;
    rig.engine.close_overlay(first).expect("close");

    // A hidden overlay draws nothing, so what its window holds is what the
    // window was handed over with.
    let other_place = Rect::new(560, 320, 200, 120);
    let mut request = window_request(&window, other_place);
    request.visible = Some(false);
    let second = rig.engine.create_overlay(&request).expect("create").id;
    rig.run_for(Duration::from_millis(300), || window.repaint());

    let probe = rig.probe(second);
    assert_eq!(probe.native_window, native, "the window is reused");
    assert_eq!(rig.stats().surfaces_built, 1);
    assert_eq!(probe.frame, other_place);
    assert!(!probe.visible);
    assert_eq!(probe.frames_presented, 0);
    let image = rig.picture(second).expect("picture");
    assert_eq!((image.size().width, image.size().height), (200, 120));
    for (x, y) in [(0, 0), (100, 60), (199, 119)] {
        assert_eq!(
            image.rgba(x, y),
            Some([0, 0, 0, 0]),
            "the reused window is empty at {x}, {y}"
        );
    }
}

#[test]
fn every_new_size_is_drawn_while_the_source_stands_still() {
    if !capture_available() {
        return;
    }
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let id = rig.overlay_of(&window, FRAME).id;
    assert!(rig.wait_until(
        PATIENCE,
        || window.repaint(),
        |rig| rig.shows(id, SOURCE_COLOR)
    ));
    for step in 1..=6 {
        // Long enough for no frame to be on its way any more: the source
        // has to be made to send one, whatever that takes.
        rig.run_for(Duration::from_millis(300), || {});
        let width = FRAME.width + step * 20;
        rig.update(
            id,
            OverlayPatch {
                frame: Some(Rect::new(FRAME.x, FRAME.y, width, FRAME.height)),
                ..Default::default()
            },
        );
        let drawn = rig.wait_until(
            PATIENCE,
            || {},
            |rig| {
                rig.picture(id)
                    .is_some_and(|image| image.size().width == width)
                    && rig.shows(id, SOURCE_COLOR)
            },
        );
        assert!(drawn, "size {step} is drawn: {:?}", rig.stats());
    }
    let stats = rig.stats();
    let _ = writeln!(
        std::io::stdout(),
        "still source: asked {} times, capture started anew {} times",
        stats.fresh_frames_asked,
        stats.captures_restarted
    );
    assert_eq!(stats.sessions_started, 1, "the session stays the same");
}

#[test]
fn an_overlay_frozen_on_a_source_that_stands_still_stays_on_its_picture() {
    if !capture_available() {
        return;
    }
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let id = rig.overlay_of(&window, FRAME).id;
    assert!(rig.wait_until(
        PATIENCE,
        || window.repaint(),
        |rig| rig.shows(id, SOURCE_COLOR)
    ));
    // Long enough for no frame to be on its way any more.
    rig.run_for(Duration::from_millis(600), || {});
    rig.update(
        id,
        OverlayPatch {
            frozen: Some(true),
            ..Default::default()
        },
    );
    // The source sends nothing to stop on. The overlay does not wait for
    // a frame for long: one that comes later would be newer than the freeze.
    let settled = rig.wait_until(PATIENCE, || {}, |rig| !rig.probe(id).owed_picture);
    assert!(
        settled,
        "the overlay stops waiting for a frame: {:?}, {:?}",
        rig.probe(id),
        rig.stats()
    );
    assert!(rig.shows(id, SOURCE_COLOR));
    // What the source does from now on is not shown.
    let (presented, fetched) = (rig.presented(id), rig.stats().frames_fetched);
    rig.run_for(Duration::from_millis(500), || window.repaint());
    assert_eq!(rig.presented(id), presented, "nothing is drawn meanwhile");
    assert_eq!(rig.stats().frames_fetched, fetched);

    // Hiding and showing it, or giving it another size, takes no frame
    // either: one taken now would be newer than the freeze.
    for patch in [
        OverlayPatch {
            visible: Some(false),
            ..Default::default()
        },
        OverlayPatch {
            visible: Some(true),
            ..Default::default()
        },
        OverlayPatch {
            frame: Some(Rect::new(FRAME.x, FRAME.y, FRAME.width + 40, FRAME.height)),
            ..Default::default()
        },
    ] {
        rig.update(id, patch);
        rig.run_for(Duration::from_millis(400), || window.repaint());
        assert!(!rig.probe(id).owed_picture);
        assert_eq!(rig.stats().frames_fetched, fetched);
    }
}

#[test]
fn hidden_and_frozen_overlays_draw_nothing_and_an_unwatched_source_is_not_read() {
    if !capture_available() {
        return;
    }
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let id = rig.overlay_of(&window, FRAME).id;
    assert!(rig.wait_until(PATIENCE, || window.repaint(), |rig| rig.presented(id) >= 2));

    for patch in [
        OverlayPatch {
            visible: Some(false),
            ..Default::default()
        },
        OverlayPatch {
            frozen: Some(true),
            ..Default::default()
        },
    ] {
        let resume = OverlayPatch {
            visible: patch.visible.map(|_| true),
            frozen: patch.frozen.map(|_| false),
            ..Default::default()
        };
        rig.update(id, patch);
        // Frames already on their way are let through first.
        rig.run_for(Duration::from_millis(300), || {});
        let (presented, fetched) = (rig.presented(id), rig.stats().frames_fetched);
        rig.run_for(Duration::from_millis(500), || window.repaint());
        assert_eq!(rig.presented(id), presented, "nothing is drawn meanwhile");
        assert_eq!(
            rig.stats().frames_fetched,
            fetched,
            "a source nobody watches is not read"
        );
        assert_eq!(
            rig.engine.stats().sessions,
            1,
            "the capture is kept, not restarted"
        );

        // The source stands still now. The overlay must get its picture anyway.
        rig.update(id, resume);
        let resumed = rig.wait_until(PATIENCE, || {}, |rig| rig.presented(id) > presented);
        assert!(resumed, "a still source is shown again without changing");
    }
    assert_eq!(rig.stats().sessions_started, 1);
}

#[test]
fn an_overlay_shown_again_gets_the_source_as_it_is_now() {
    if !capture_available() {
        return;
    }
    const BEFORE: [u8; 3] = [200, 40, 40];
    const BETWEEN: [u8; 3] = [40, 200, 40];
    const NOW: [u8; 3] = [230, 200, 20];

    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let id = rig.overlay_of(&window, FRAME).id;
    assert!(rig.wait_until(
        PATIENCE,
        || window.fill(BEFORE),
        |rig| rig.shows(id, BEFORE)
    ));

    rig.update(
        id,
        OverlayPatch {
            visible: Some(false),
            ..Default::default()
        },
    );
    // More changes than the capture keeps frames, then silence.
    for color in [BETWEEN, BEFORE, BETWEEN, BEFORE, NOW] {
        window.fill(color);
        rig.run_for(Duration::from_millis(120), || {});
    }
    rig.run_for(Duration::from_millis(300), || {});

    rig.update(
        id,
        OverlayPatch {
            visible: Some(true),
            ..Default::default()
        },
    );
    let current = rig.wait_until(PATIENCE, || {}, |rig| rig.shows(id, NOW));
    assert!(
        current,
        "the overlay shows the source as it is, not as it was"
    );
}

#[test]
fn an_overlay_is_limited_to_its_refresh_rate_and_still_gets_the_last_frame() {
    if !capture_available() {
        return;
    }
    const LAST: [u8; 3] = [250, 120, 10];
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let mut request = window_request(&window, FRAME);
    request.refresh_rate = Some(RefreshRate::Fps15);
    let id = rig.engine.create_overlay(&request).expect("create").id;
    assert!(rig.wait_until(PATIENCE, || window.repaint(), |rig| rig.presented(id) >= 1));

    // A source that changes far more often than 15 times a second.
    let started = Instant::now();
    let before = rig.presented(id);
    let mut shade = 0u8;
    while started.elapsed() < Duration::from_secs(2) {
        shade = shade.wrapping_add(7);
        window.fill([shade, 90, 160]);
        rig.pump();
        std::thread::sleep(Duration::from_millis(5));
    }
    let elapsed = started.elapsed().as_secs_f64();
    let presented = rig.presented(id) - before;
    let limit = (elapsed * 15.0).ceil() as u64 + 3;
    assert!(
        presented <= limit,
        "{presented} frames in {elapsed:.2} s is more than 15 per second"
    );
    assert!(presented >= 10, "only {presented} frames in {elapsed:.2} s");

    // The change that ends the burst comes too early for the overlay's
    // rhythm. It must be drawn when it is due, not dropped.
    window.fill(LAST);
    let shown = rig.wait_until(PATIENCE, || {}, |rig| rig.shows(id, LAST));
    assert!(shown, "the last frame of a burst reaches the overlay");
}

#[test]
fn closing_the_source_window_marks_its_overlays_lost() {
    if !capture_available() {
        return;
    }
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let ids = [
        rig.overlay_of(&window, frame_at(0)).id,
        rig.overlay_of(&window, frame_at(1)).id,
    ];
    assert!(rig.wait_until(
        PATIENCE,
        || window.repaint(),
        // The first frame can be from before the window painted itself.
        |rig| rig.shows(ids[0], SOURCE_COLOR)
    ));
    let target = CaptureTarget::window(window.id());
    window.close();

    let lost = rig.wait_until(
        PATIENCE,
        || {},
        |rig| {
            rig.engine
                .overlays()
                .iter()
                .all(|overlay| overlay.state == OverlayState::SourceLost)
        },
    );
    assert!(lost, "the closed window was not reported");
    for overlay in rig.engine.overlays() {
        assert_eq!(overlay.lost_reason, Some(SessionEndReason::SourceClosed));
    }
    assert_eq!(rig.engine.stats().sessions, 0);
    assert_eq!(rig.stats().live_sessions, 0);
    // The windows stay, with their last picture.
    assert!(rig.probe(ids[0]).visible);
    assert!(rig.shows(ids[0], SOURCE_COLOR));

    // The source is gone for good: reconnecting and a new overlay both say so.
    assert_eq!(
        rig.engine.reconnect_overlay(ids[0]),
        Err(EngineError::Backend(BackendError::SourceNotFound))
    );
    assert_eq!(
        rig.engine.create_overlay(&CreateOverlay::of(target)),
        Err(EngineError::Backend(BackendError::SourceNotFound))
    );
    assert_eq!(
        rig.stats().live_surfaces,
        2,
        "the failed overlay left no window"
    );
}

#[test]
fn what_the_system_will_not_capture_is_refused_and_leaves_nothing_behind() {
    if !capture_available() {
        return;
    }
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let id = rig.overlay_of(&window, FRAME).id;
    let own_overlay = rig.probe(id).native_window;

    // An overlay window is of a kind Windows Graphics Capture rejects.
    let refused = rig
        .engine
        .create_overlay(&CreateOverlay::of(CaptureTarget::window(own_overlay)));
    assert_eq!(
        refused,
        Err(EngineError::Backend(BackendError::SourceRefused))
    );
    let stats = rig.stats();
    assert_eq!((stats.live_sessions, stats.live_surfaces), (1, 1));
    assert_eq!(stats.sessions_started, 1, "nothing was started for it");
    assert_eq!(rig.engine.overlays().len(), 1);

    // The list offers monitors and other applications' windows only.
    let sources = rig.engine.list_sources().expect("sources");
    assert!(
        sources
            .monitors
            .first()
            .is_some_and(|monitor| monitor.primary)
    );
    assert!(
        sources
            .windows
            .iter()
            .all(|listed| listed.id != own_overlay && listed.id != window.id()),
        "the app's own windows are not offered"
    );
}

#[test]
fn the_window_follows_its_description() {
    if !capture_available() {
        return;
    }
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let id = rig.overlay_of(&window, FRAME).id;
    let probe = rig.probe(id);
    assert_eq!(probe.frame, FRAME);
    assert!(probe.visible && probe.always_on_top && probe.connected);
    assert!(!probe.click_through && !probe.excluded_from_capture);
    assert_eq!(probe.opacity_percent, 100);

    let moved = Rect::new(520, 300, 320, 200);
    rig.update(
        id,
        OverlayPatch {
            frame: Some(moved),
            opacity_percent: Some(40),
            click_through: Some(true),
            always_on_top: Some(false),
            exclude_from_capture: Some(true),
            ..Default::default()
        },
    );
    let probe = rig.probe(id);
    assert_eq!(probe.frame, moved);
    assert!(probe.visible && probe.click_through && probe.excluded_from_capture);
    assert!(!probe.always_on_top);
    assert_eq!(probe.opacity_percent, 40);

    // The picture is drawn at the new size.
    let resized = rig.wait_until(
        PATIENCE,
        || window.repaint(),
        |rig| {
            rig.picture(id)
                .is_some_and(|image| (image.size().width, image.size().height) == (320, 200))
        },
    );
    assert!(resized, "the overlay draws at its new size");

    rig.update(
        id,
        OverlayPatch {
            visible: Some(false),
            click_through: Some(false),
            always_on_top: Some(true),
            ..Default::default()
        },
    );
    let probe = rig.probe(id);
    assert!(!probe.visible && !probe.click_through && probe.always_on_top);
    assert_eq!(probe.frame, moved, "hiding does not move the window");
}

#[test]
fn a_lost_graphics_device_is_replaced_and_the_overlays_run_again() {
    if !capture_available() {
        return;
    }
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let ids = [
        rig.overlay_of(&window, frame_at(0)).id,
        rig.overlay_of(&window, frame_at(1)).id,
    ];
    assert!(rig.wait_until(
        PATIENCE,
        || window.repaint(),
        |rig| ids.iter().all(|id| rig.presented(*id) >= 1)
    ));
    let before: Vec<u64> = ids.iter().map(|id| rig.presented(*id)).collect();

    rig.engine.backend().simulate_device_loss();
    let running = rig.wait_until(
        PATIENCE,
        || window.repaint(),
        |rig| {
            ids.iter()
                .zip(&before)
                .all(|(id, before)| rig.presented(*id) > *before && rig.shows(*id, SOURCE_COLOR))
        },
    );
    assert!(
        running,
        "the overlays did not come back after the device was lost"
    );
    for overlay in rig.engine.overlays() {
        assert_eq!(overlay.state, OverlayState::Live);
        assert_eq!(overlay.lost_reason, None);
    }
    let stats = rig.stats();
    assert_eq!(stats.device_losses, 1);
    assert_eq!((stats.live_sessions, stats.sessions_started), (1, 2));
    assert_eq!(rig.engine.stats().sessions, 1);
    assert_eq!(stats.live_surfaces, 2);
}

#[test]
fn a_frozen_overlay_has_a_picture_again_after_a_device_loss() {
    if !capture_available() {
        return;
    }
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let id = rig.overlay_of(&window, FRAME).id;
    assert!(rig.wait_until(
        PATIENCE,
        || window.repaint(),
        |rig| rig.shows(id, SOURCE_COLOR)
    ));
    rig.update(
        id,
        OverlayPatch {
            frozen: Some(true),
            ..Default::default()
        },
    );
    rig.run_for(Duration::from_millis(300), || {});
    let before = rig.presented(id);

    // The picture was in the swap chain that went with the device.
    rig.engine.backend().simulate_device_loss();
    let back = rig.wait_until(PATIENCE, || {}, |rig| rig.shows(id, SOURCE_COLOR));
    assert!(
        back,
        "a frozen overlay stayed empty after the device was lost"
    );
    let presented = rig.presented(id);
    assert_eq!(presented, before + 1, "one frame fills the new swap chain");

    // And it is frozen as before.
    rig.run_for(Duration::from_millis(500), || window.repaint());
    assert_eq!(rig.presented(id), presented);
    let overlay = rig.engine.overlays().into_iter().find(|o| o.id == id);
    assert!(overlay.is_some_and(|overlay| overlay.frozen));
}
