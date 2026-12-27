//! How an overlay looks and what it is dressed with, on the real Windows
//! backend: every attribute is set through the engine and read back from
//! the system or from the picture the overlay presented.
#![cfg(windows)]

mod support;

use std::time::Duration;

use support::rig::{PATIENCE, Rig, capture_available, window_request};
use support::{SOURCE_COLOR, SourceWindow, close_to};
use ulo_core::Rect;
use ulo_core::engine::{Color, OverlayId, OverlayPatch, OverlayStyle};
use ulo_core::interact::scaled;
use ulo_core::shadow::SHADOW_REACH;
use ulo_core::view::{ContentFit, ViewSpec};

const FRAME: Rect = Rect::new(600, 60, 240, 180);
const RED: Color = Color::rgba(255, 0, 0, 255);
const BLUE: Color = Color::rgba(0, 0, 255, 255);

fn stretch() -> ViewSpec {
    ViewSpec {
        fit: ContentFit::Stretch,
        ..ViewSpec::default()
    }
}

fn pixel(rig: &Rig, overlay: OverlayId, x: u32, y: u32) -> Option<[u8; 4]> {
    rig.picture(overlay).and_then(|image| image.rgba(x, y))
}

/// Waits until the overlay's picture has `color` at a point.
fn wait_for_pixel(
    rig: &mut Rig,
    window: &SourceWindow,
    overlay: OverlayId,
    at: (u32, u32),
    color: [u8; 4],
) -> bool {
    rig.wait_until(
        PATIENCE,
        || window.repaint(),
        |rig| {
            pixel(rig, overlay, at.0, at.1).is_some_and(|actual| {
                close_to(actual, [color[0], color[1], color[2]], 3) && actual[3] == color[3]
            })
        },
    )
}

/// Waits until the overlay's picture is opaque at a point.
fn wait_until_opaque(
    rig: &mut Rig,
    window: &SourceWindow,
    overlay: OverlayId,
    at: (u32, u32),
) -> bool {
    rig.wait_until(
        PATIENCE,
        || window.repaint(),
        |rig| pixel(rig, overlay, at.0, at.1).is_some_and(|actual| actual[3] == 255),
    )
}

#[test]
fn corners_border_and_background_are_part_of_the_picture() {
    if !capture_available() {
        return;
    }
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let mut request = window_request(&window, FRAME);
    request.view = Some(stretch());
    request.style = Some(OverlayStyle {
        corner_radius: 24,
        border_width: 4,
        border_color: RED,
        ..OverlayStyle::default()
    });
    let id = rig.engine.create_overlay(&request).expect("create").id;
    assert!(rig.wait_until(
        PATIENCE,
        || window.repaint(),
        |rig| rig.shows(id, SOURCE_COLOR)
    ));
    let scale = rig.probe(id).scale_percent;
    let border = scaled(4, scale);
    // Nothing outside the round corner, the border along the edge, the
    // source inside it.
    assert_eq!(pixel(&rig, id, 0, 0), Some([0, 0, 0, 0]));
    assert_eq!(pixel(&rig, id, 239, 179), Some([0, 0, 0, 0]));
    assert_eq!(pixel(&rig, id, 120, 0), Some([255, 0, 0, 255]));
    assert_eq!(pixel(&rig, id, 120, border - 1), Some([255, 0, 0, 255]));
    assert_eq!(pixel(&rig, id, border - 1, 90), Some([255, 0, 0, 255]));
    // Past the border comes the picture (the captured window's own frame
    // and title bar here, whatever colour the system gives them).
    let inside = pixel(&rig, id, 120, border + 1).expect("pixel");
    assert!(inside != [255, 0, 0, 255] && inside[3] == 255, "{inside:?}");

    // The style changes while the source stands still: the overlay draws
    // again by itself.
    rig.update(
        id,
        OverlayPatch {
            style: Some(OverlayStyle::default()),
            ..Default::default()
        },
    );
    assert!(
        wait_until_opaque(&mut rig, &window, id, (0, 0)),
        "a bare overlay is opaque to its corner"
    );
    let edge = pixel(&rig, id, 120, 0).expect("pixel");
    assert!(edge != [255, 0, 0, 255], "the border is gone");

    // A tall overlay of a wide window: the background shows above and below.
    rig.update(
        id,
        OverlayPatch {
            frame: Some(Rect::new(600, 60, 200, 400)),
            view: Some(ViewSpec::default()),
            style: Some(OverlayStyle {
                background: BLUE,
                ..OverlayStyle::default()
            }),
            ..Default::default()
        },
    );
    assert!(
        wait_for_pixel(&mut rig, &window, id, (100, 10), [0, 0, 255, 255]),
        "the background fills what the picture leaves free"
    );
    assert!(rig.shows(id, SOURCE_COLOR));
    assert_eq!(pixel(&rig, id, 100, 389), Some([0, 0, 255, 255]));
}

#[test]
fn a_shadow_follows_its_overlay_and_goes_with_it() {
    if !capture_available() {
        return;
    }
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let mut request = window_request(&window, FRAME);
    request.style = Some(OverlayStyle {
        shadow: true,
        ..OverlayStyle::default()
    });
    let id = rig.engine.create_overlay(&request).expect("create").id;
    let around = |frame: Rect, scale: u32| {
        let reach = scaled(SHADOW_REACH, scale);
        Rect::new(
            frame.x - reach as i32,
            frame.y - reach as i32,
            frame.width + reach * 2,
            frame.height + reach * 2,
        )
    };
    let probe = rig.probe(id);
    assert_eq!(probe.shadow, Some(around(FRAME, probe.scale_percent)));
    assert!(probe.shadow_below, "the shadow is right below the overlay");
    assert!(!probe.shadow_excluded_from_capture);
    assert_eq!(probe.frame, FRAME, "the overlay itself is where it was put");

    // It moves and grows with the overlay, and stays below it whichever
    // group of windows the overlay is in.
    let moved = Rect::new(520, 300, 320, 200);
    rig.update(
        id,
        OverlayPatch {
            frame: Some(moved),
            always_on_top: Some(false),
            exclude_from_capture: Some(true),
            opacity_percent: Some(50),
            ..Default::default()
        },
    );
    let probe = rig.probe(id);
    assert_eq!(probe.shadow, Some(around(moved, probe.scale_percent)));
    assert!(probe.shadow_below && !probe.always_on_top);
    assert!(
        probe.shadow_excluded_from_capture,
        "a hidden overlay's shadow is hidden from captures too"
    );
    rig.update(
        id,
        OverlayPatch {
            always_on_top: Some(true),
            ..Default::default()
        },
    );
    assert!(rig.probe(id).shadow_below);

    // Hidden with the overlay, back with it, gone when the style says so.
    rig.update(
        id,
        OverlayPatch {
            visible: Some(false),
            ..Default::default()
        },
    );
    assert_eq!(rig.probe(id).shadow, None);
    rig.update(
        id,
        OverlayPatch {
            visible: Some(true),
            ..Default::default()
        },
    );
    assert!(rig.probe(id).shadow.is_some() && rig.probe(id).shadow_below);
    rig.update(
        id,
        OverlayPatch {
            style: Some(OverlayStyle::default()),
            ..Default::default()
        },
    );
    assert_eq!(rig.probe(id).shadow, None);
}

#[test]
fn a_reused_window_has_nothing_of_the_dress_of_the_overlay_before_it() {
    if !capture_available() {
        return;
    }
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let mut request = window_request(&window, FRAME);
    request.view = Some(stretch());
    request.style = Some(OverlayStyle {
        corner_radius: 30,
        border_width: 6,
        border_color: RED,
        shadow: true,
        background: BLUE,
    });
    request.opacity_percent = Some(40);
    request.click_through = Some(true);
    request.sensitive = Some(true);
    let first = rig.engine.create_overlay(&request).expect("create").id;
    assert!(rig.wait_until(
        PATIENCE,
        || window.repaint(),
        |rig| rig.shows(first, SOURCE_COLOR)
    ));
    let probe = rig.probe(first);
    assert!(probe.shadow.is_some() && probe.click_through && probe.excluded_from_capture);
    assert_eq!(probe.opacity_percent, 40);
    let native = probe.native_window;
    rig.engine.close_overlay(first).expect("close");

    let mut plain = window_request(&window, FRAME);
    plain.view = Some(stretch());
    let second = rig.engine.create_overlay(&plain).expect("create").id;
    let probe = rig.probe(second);
    assert_eq!(probe.native_window, native, "the window is reused");
    assert_eq!(probe.shadow, None);
    assert!(!probe.click_through && !probe.excluded_from_capture && !probe.controls_shown);
    assert_eq!(probe.opacity_percent, 100);
    assert!(
        wait_until_opaque(&mut rig, &window, second, (0, 0)),
        "no round corner is left"
    );
    let edge = pixel(&rig, second, 120, 1).expect("pixel");
    assert!(edge != [255, 0, 0, 255], "no border is left: {edge:?}");
    assert!(rig.shows(second, SOURCE_COLOR));
}

#[test]
fn a_frozen_overlay_draws_the_picture_it_stopped_on_with_a_new_look() {
    if !capture_available() {
        return;
    }
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let mut request = window_request(&window, FRAME);
    request.view = Some(stretch());
    let id = rig.engine.create_overlay(&request).expect("create").id;
    assert!(rig.wait_until(
        PATIENCE,
        || window.repaint(),
        |rig| rig.shows(id, SOURCE_COLOR)
    ));
    assert!(!rig.probe(id).holds_still);
    rig.update(
        id,
        OverlayPatch {
            frozen: Some(true),
            ..Default::default()
        },
    );
    // It takes the frame it stops on and keeps a copy of it.
    assert!(
        rig.wait_until(PATIENCE, || {}, |rig| rig.probe(id).holds_still),
        "the overlay keeps its picture"
    );
    rig.run_for(Duration::from_millis(300), || {});

    // The source changes; the frozen overlay must not follow, whatever is
    // done to its look and size.
    let other = [200, 40, 40];
    window.fill(other);
    rig.update(
        id,
        OverlayPatch {
            frame: Some(Rect::new(600, 60, 300, 200)),
            style: Some(OverlayStyle {
                corner_radius: 20,
                ..OverlayStyle::default()
            }),
            view: Some(ViewSpec {
                zoom_percent: 300,
                ..stretch()
            }),
            ..Default::default()
        },
    );
    let redrawn = rig.wait_until(
        PATIENCE,
        || window.fill(other),
        |rig| {
            rig.picture(id).is_some_and(|image| {
                image.size().width == 300 && image.rgba(0, 0) == Some([0, 0, 0, 0])
            })
        },
    );
    assert!(redrawn, "a frozen overlay takes a new size and look");
    assert!(
        rig.shows(id, SOURCE_COLOR),
        "and still shows what it stopped on"
    );
    let presented = rig.presented(id);
    rig.run_for(Duration::from_millis(400), || window.fill(other));
    assert_eq!(rig.presented(id), presented, "nothing else is drawn");

    // Running again, it shows the source as it is now and lets its copy go.
    rig.update(
        id,
        OverlayPatch {
            frozen: Some(false),
            ..Default::default()
        },
    );
    assert!(!rig.probe(id).holds_still);
    assert!(rig.wait_until(PATIENCE, || window.fill(other), |rig| rig.shows(id, other)));
}

#[test]
fn a_sensitive_overlay_is_kept_out_of_captures_and_privacy_mode_hides_it() {
    if !capture_available() {
        return;
    }
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let mut request = window_request(&window, FRAME);
    request.sensitive = Some(true);
    let sensitive = rig.engine.create_overlay(&request).expect("create").id;
    let plain = rig.overlay_of(&window, Rect::new(600, 300, 240, 180)).id;
    assert!(rig.probe(sensitive).excluded_from_capture);
    assert!(!rig.probe(plain).excluded_from_capture);

    assert!(rig.engine.set_privacy_mode(true));
    assert!(!rig.probe(sensitive).visible);
    assert!(rig.probe(plain).visible);
    let info = rig.engine.overlay(sensitive).expect("overlay");
    assert!(info.hidden_by_privacy_mode && info.config.visible);

    assert!(rig.engine.set_privacy_mode(false));
    assert!(rig.probe(sensitive).visible);
    assert!(rig.wait_until(
        PATIENCE,
        || window.repaint(),
        |rig| rig.shows(sensitive, SOURCE_COLOR)
    ));
}
