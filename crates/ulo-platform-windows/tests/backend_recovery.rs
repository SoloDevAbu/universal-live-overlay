//! Sources that go away and come back, on the real Windows backend: a window
//! of another application is closed and opened again, and the system says
//! that the monitors changed.
#![cfg(windows)]

mod support;

use std::time::Duration;

use support::rig::{PATIENCE, Rig, capture_available};
use support::{OtherApp, SOURCE_COLOR, SourceWindow};
use ulo_core::Rect;
use ulo_core::engine::{
    CaptureTarget, CreateOverlay, OverlayId, OverlayInfo, OverlayState, SessionEndReason,
};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    PostMessageW, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos, WM_DISPLAYCHANGE,
};

const FRAME: Rect = Rect::new(620, 80, 240, 180);

/// Not a test: the other application of [`OtherApp`].
#[test]
#[ignore = "runs as the other application of the tests below"]
fn window_of_another_application() {
    OtherApp::run();
}

/// The listed window with exactly this title, once it is there.
fn listed(rig: &mut Rig, title: &str) -> CaptureTarget {
    let mut target = None;
    let found = rig.wait_until(
        PATIENCE,
        || {},
        |rig| {
            let sources = rig.engine.list_sources().expect("list sources");
            target = sources
                .windows
                .iter()
                .find(|window| window.title.reveal() == title)
                .map(|window| CaptureTarget::window(window.id));
            target.is_some()
        },
    );
    assert!(found, "the other application's window is listed");
    target.expect("a target")
}

fn overlay(rig: &Rig, id: OverlayId) -> OverlayInfo {
    rig.engine.overlay(id).expect("overlay")
}

fn shows_its_source(rig: &mut Rig, id: OverlayId) -> bool {
    rig.wait_until(PATIENCE, || {}, |rig| rig.shows(id, SOURCE_COLOR))
}

#[test]
fn an_overlay_gets_its_window_back_when_that_is_opened_again() {
    if !capture_available() {
        return;
    }
    const TITLE: &str = "ULO recovery source";
    let mut rig = Rig::new();
    let app = OtherApp::open(TITLE);
    let mut request = CreateOverlay::of(listed(&mut rig, TITLE));
    request.frame = Some(FRAME);
    let id = rig.engine.create_overlay(&request).expect("create").id;
    assert!(shows_its_source(&mut rig, id));

    app.close();
    let lost = rig.wait_until(
        PATIENCE,
        || {},
        |rig| overlay(rig, id).state == OverlayState::SourceLost,
    );
    assert!(lost, "the closed window was not reported");
    assert_eq!(
        overlay(&rig, id).lost_reason,
        Some(SessionEndReason::SourceClosed)
    );

    // The same application with another document is not the same window.
    let other = OtherApp::open("ULO recovery source 2");
    listed(&mut rig, "ULO recovery source 2");
    assert!(!rig.engine.recover());
    other.close();

    let _app = OtherApp::open(TITLE);
    let target = listed(&mut rig, TITLE);
    assert!(rig.engine.recover(), "the window is recognized");
    let back = overlay(&rig, id);
    assert_eq!(back.state, OverlayState::Live);
    assert_eq!(back.config.source.target, target);
    assert!(shows_its_source(&mut rig, id));
}

#[test]
fn a_saved_overlay_opens_on_its_window_or_waits_out_of_sight() {
    if !capture_available() {
        return;
    }
    const TITLE: &str = "ULO layout source";
    let mut rig = Rig::new();
    let app = OtherApp::open(TITLE);
    let mut request = CreateOverlay::of(listed(&mut rig, TITLE));
    request.frame = Some(FRAME);
    let id = rig.engine.create_overlay(&request).expect("create").id;
    let saved = rig.engine.describe_for_saving(&[id]).expect("describe");
    assert!(!saved[0].source.ambiguous);
    rig.engine.close_all();
    app.close();

    let restore = |rig: &mut Rig| {
        let mut opened = rig.engine.restore_overlays(saved.clone());
        opened.remove(0).expect("restore")
    };
    let waiting = restore(&mut rig);
    assert_eq!(waiting.lost_reason, Some(SessionEndReason::NotRestored));
    assert!(!rig.probe(waiting.id).visible, "no empty window is shown");

    let _app = OtherApp::open(TITLE);
    listed(&mut rig, TITLE);
    assert!(rig.engine.recover());
    assert!(rig.probe(waiting.id).visible);
    assert!(shows_its_source(&mut rig, waiting.id));

    let direct = restore(&mut rig);
    assert_eq!(direct.state, OverlayState::Live);
    assert_eq!(direct.config.frame, FRAME);
    assert!(shows_its_source(&mut rig, direct.id));
}

#[test]
fn a_change_of_the_monitors_is_reported_and_moves_no_overlay() {
    if !capture_available() {
        return;
    }
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let id = rig.overlay_of(&window, FRAME).id;
    let native = HWND(rig.probe(id).native_window as usize as *mut core::ffi::c_void);
    assert_eq!(rig.engine.recovery_wanted(), None);

    // The desktop moves the window, as it does when a monitor goes away,
    // and every window is told of the change.
    // SAFETY: the window is live; both calls work from any thread.
    unsafe {
        SetWindowPos(
            native,
            None,
            30,
            40,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOSIZE | SWP_NOZORDER,
        )
        .expect("move the overlay's window");
        PostMessageW(Some(native), WM_DISPLAYCHANGE, WPARAM(32), LPARAM(0)).expect("post");
    }
    assert_ne!(rig.probe(id).frame, FRAME);
    let reported = rig.wait_until(
        PATIENCE,
        || {},
        |rig| rig.engine.recovery_wanted().is_some(),
    );
    assert!(reported, "the change was not reported");
    assert_eq!(
        rig.probe(id).frame,
        FRAME,
        "the overlay is back in its place"
    );
    assert!(!rig.engine.recover(), "it can be reached where it is");
    assert_eq!(overlay(&rig, id).config.frame, FRAME);
    assert_eq!(rig.engine.recovery_wanted(), None);
    rig.run_for(Duration::from_millis(100), || {});
}
