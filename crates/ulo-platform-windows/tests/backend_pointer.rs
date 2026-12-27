//! The user's hands on an overlay, on the real Windows backend: the overlay
//! windows are sent the mouse messages a real pointer produces, and where
//! the windows go and what the engine learns is read back.
//!
//! The tests share the one real pointer of the desktop (the controls only
//! show while it is on the overlay), so they run one at a time.
#![cfg(windows)]

mod support;

use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use support::rig::{PATIENCE, Rig, capture_available, window_request};
use support::{SOURCE_COLOR, SourceWindow};
use ulo_core::controls::{ControlLayout, OverlayControl};
use ulo_core::engine::{OverlayId, OverlayPatch};
use ulo_core::{Rect, Size};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, PostMessageW, SetCursorPos, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
};

const FRAME: Rect = Rect::new(500, 200, 240, 180);
/// `wParam` of a mouse message while the main button is down.
const MK_LBUTTON: usize = 1;

static DESKTOP: Mutex<()> = Mutex::new(());

/// Takes the desktop's pointer for one test and parks it at `at`.
fn pointer_at(at: (i32, i32)) -> MutexGuard<'static, ()> {
    let guard = DESKTOP
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut now = POINT::default();
    // SAFETY: plain calls; `now` is valid for the second.
    unsafe {
        SetCursorPos(at.0, at.1).expect("move the pointer");
        GetCursorPos(&mut now).expect("read the pointer");
    }
    assert_eq!((now.x, now.y), at, "the test desktop has a pointer to move");
    guard
}

/// Sends an overlay window a mouse message for a desktop pixel, the way
/// the system does: relative to where the window is at that moment.
fn send(rig: &Rig, overlay: OverlayId, message: u32, at: (i32, i32)) {
    let probe = rig.probe(overlay);
    let x = (at.0 - probe.frame.x) as i16 as u16;
    let y = (at.1 - probe.frame.y) as i16 as u16;
    let buttons = if message == WM_LBUTTONUP {
        0
    } else {
        MK_LBUTTON
    };
    let hwnd = HWND(probe.native_window as usize as *mut std::ffi::c_void);
    // SAFETY: posting takes any window handle and plain values.
    unsafe {
        PostMessageW(
            Some(hwnd),
            message,
            WPARAM(buttons),
            LPARAM(((u32::from(y) << 16) | u32::from(x)) as isize),
        )
    }
    .expect("post a mouse message");
}

/// Presses the button at a desktop pixel and waits until the overlay is held.
fn press(rig: &mut Rig, overlay: OverlayId, at: (i32, i32)) {
    send(rig, overlay, WM_LBUTTONDOWN, at);
    assert!(
        rig.wait_until(PATIENCE, || {}, |rig| rig.probe(overlay).dragging),
        "the overlay is held"
    );
}

/// Moves the held pointer to a desktop pixel and waits for the overlay to
/// be at `expected`.
fn drag_to(rig: &mut Rig, overlay: OverlayId, at: (i32, i32), expected: Rect) {
    send(rig, overlay, WM_MOUSEMOVE, at);
    let arrived = rig.wait_until(PATIENCE, || {}, |rig| rig.probe(overlay).frame == expected);
    assert!(
        arrived,
        "the overlay is at {:?}, not at {expected:?}",
        rig.probe(overlay).frame
    );
}

fn release(rig: &mut Rig, overlay: OverlayId, at: (i32, i32)) {
    send(rig, overlay, WM_LBUTTONUP, at);
    assert!(rig.wait_until(PATIENCE, || {}, |rig| !rig.probe(overlay).dragging));
}

fn recorded_frame(rig: &Rig, overlay: OverlayId) -> Rect {
    rig.engine.overlay(overlay).expect("overlay").config.frame
}

/// The primary monitor's top-left corner.
fn desktop_origin(rig: &mut Rig) -> (i32, i32) {
    let sources = rig.engine.list_sources().expect("sources");
    let primary = sources.monitors.first().expect("a monitor");
    (primary.bounds.x, primary.bounds.y)
}

#[test]
fn the_user_moves_an_overlay_and_the_engine_learns_where_it_went() {
    if !capture_available() {
        return;
    }
    let _pointer = pointer_at((30, 700));
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let mut request = window_request(&window, FRAME);
    request.snap = Some(false);
    let id = rig.engine.create_overlay(&request).expect("create").id;

    // Held by its body, the overlay goes where the pointer goes.
    press(&mut rig, id, (620, 290));
    drag_to(&mut rig, id, (520, 390), Rect::new(400, 300, 240, 180));
    drag_to(&mut rig, id, (700, 250), Rect::new(580, 160, 240, 180));
    assert_eq!(
        recorded_frame(&rig, id),
        FRAME,
        "nothing is reported while the overlay is on its way"
    );
    // A change that has nothing to do with the frame leaves it in the hand.
    rig.update(
        id,
        OverlayPatch {
            opacity_percent: Some(60),
            ..Default::default()
        },
    );
    let probe = rig.probe(id);
    assert!(probe.dragging && probe.frame == Rect::new(580, 160, 240, 180));

    release(&mut rig, id, (700, 250));
    let landed = Rect::new(580, 160, 240, 180);
    assert!(
        rig.wait_until(PATIENCE, || {}, |rig| recorded_frame(rig, id) == landed),
        "the engine records where the overlay was let go"
    );
    assert_eq!(rig.probe(id).frame, landed);

    // Moves of the pointer after that do nothing.
    send(&rig, id, WM_MOUSEMOVE, (300, 300));
    rig.run_for(Duration::from_millis(200), || {});
    assert_eq!(rig.probe(id).frame, landed);

    // The description wins over the hand: a frame given mid-drag ends it.
    press(&mut rig, id, (700, 250));
    drag_to(&mut rig, id, (720, 270), Rect::new(600, 180, 240, 180));
    rig.update(
        id,
        OverlayPatch {
            frame: Some(FRAME),
            ..Default::default()
        },
    );
    let probe = rig.probe(id);
    assert!(!probe.dragging && probe.frame == FRAME);
    release(&mut rig, id, (720, 270));

    // A drag that ends because the overlay stops taking the pointer ends
    // where the window is, and the engine learns it.
    press(&mut rig, id, (620, 290));
    let left_at = Rect::new(520, 220, 240, 180);
    drag_to(&mut rig, id, (640, 310), left_at);
    rig.update(
        id,
        OverlayPatch {
            click_through: Some(true),
            ..Default::default()
        },
    );
    assert!(
        rig.wait_until(PATIENCE, || {}, |rig| recorded_frame(rig, id) == left_at),
        "the engine records where the overlay was left"
    );
    let probe = rig.probe(id);
    assert!(!probe.dragging && probe.frame == left_at);
}

#[test]
fn an_edge_resizes_and_a_locked_overlay_keeps_its_proportions() {
    if !capture_available() {
        return;
    }
    let _pointer = pointer_at((30, 700));
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let mut request = window_request(&window, FRAME);
    request.snap = Some(false);
    let id = rig.engine.create_overlay(&request).expect("create").id;
    assert!(rig.wait_until(
        PATIENCE,
        || window.repaint(),
        |rig| rig.shows(id, SOURCE_COLOR)
    ));

    // The right edge, in the middle of its height: only the width follows.
    press(&mut rig, id, (739, 290));
    drag_to(&mut rig, id, (799, 320), Rect::new(500, 200, 300, 180));
    release(&mut rig, id, (799, 320));
    let wide = Rect::new(500, 200, 300, 180);
    assert!(rig.wait_until(PATIENCE, || {}, |rig| recorded_frame(rig, id) == wide));
    let redrawn = rig.wait_until(
        PATIENCE,
        || {},
        |rig| {
            rig.picture(id)
                .is_some_and(|image| image.size().width == 300)
        },
    );
    assert!(redrawn, "the picture is drawn at the new size by itself");

    // The top-left corner with the proportions locked (5 to 3 now): the
    // opposite corner stays, and the shape too.
    rig.update(
        id,
        OverlayPatch {
            aspect_locked: Some(true),
            ..Default::default()
        },
    );
    press(&mut rig, id, (500, 200));
    send(&rig, id, WM_MOUSEMOVE, (400, 190));
    assert!(rig.wait_until(PATIENCE, || {}, |rig| rig.probe(id).frame != wide));
    release(&mut rig, id, (400, 190));
    let frame = rig.probe(id).frame;
    assert_eq!(
        (frame.x + frame.width as i32, frame.y + frame.height as i32),
        (800, 380),
        "the corner that was not held stays where it is"
    );
    assert!(frame.width > 300, "{frame:?}");
    let off = i64::from(frame.width) * 3 - i64::from(frame.height) * 5;
    assert!(off.abs() <= 5, "{frame:?} is not 5 to 3");
    assert!(rig.wait_until(PATIENCE, || {}, |rig| recorded_frame(rig, id) == frame));
}

#[test]
fn a_dragged_overlay_snaps_to_the_screen_edge_and_to_other_overlays() {
    if !capture_available() {
        return;
    }
    let _pointer = pointer_at((30, 700));
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let (left, top) = desktop_origin(&mut rig);
    let start = Rect::new(left + 300, top + 200, 240, 180);
    let id = rig.overlay_of(&window, start).id;
    // A second overlay to the right, with a gap.
    let other = Rect::new(left + 620, top + 200, 200, 180);
    rig.overlay_of(&window, other);

    let hold = (start.x + 120, start.y + 90);
    press(&mut rig, id, hold);
    // 7 pixels from the left edge of the screen: it jumps to the edge.
    drag_to(
        &mut rig,
        id,
        (hold.0 - 293, hold.1),
        Rect::new(left, start.y, 240, 180),
    );
    // Further away it is free again, exactly where the pointer has it.
    drag_to(
        &mut rig,
        id,
        (hold.0 - 250, hold.1),
        Rect::new(left + 50, start.y, 240, 180),
    );
    // Its right edge 5 pixels from the other overlay's left: they touch.
    drag_to(
        &mut rig,
        id,
        (hold.0 + 75, hold.1),
        Rect::new(other.x - 240, start.y, 240, 180),
    );
    release(&mut rig, id, (hold.0 + 75, hold.1));
    let landed = Rect::new(other.x - 240, start.y, 240, 180);
    assert!(rig.wait_until(PATIENCE, || {}, |rig| recorded_frame(rig, id) == landed));
}

#[test]
fn the_controls_show_under_the_pointer_and_do_what_they_stand_for() {
    if !capture_available() {
        return;
    }
    // The real pointer is on the overlay, or the system reports at once
    // that it left.
    let _pointer = pointer_at((FRAME.x + 60, FRAME.y + 120));
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let id = rig.overlay_of(&window, FRAME).id;
    assert!(rig.wait_until(
        PATIENCE,
        || window.repaint(),
        |rig| rig.shows(id, SOURCE_COLOR)
    ));

    send(&rig, id, WM_MOUSEMOVE, (FRAME.x + 60, FRAME.y + 120));
    assert!(
        rig.wait_until(PATIENCE, || {}, |rig| rig.probe(id).controls_shown),
        "the controls show while the pointer is on the overlay"
    );
    let scale = rig.probe(id).scale_percent;
    let layout = ControlLayout::for_surface(Size::new(FRAME.width, FRAME.height), scale)
        .expect("room for the controls");
    let middle_of = |control: OverlayControl| {
        let place = layout
            .buttons
            .iter()
            .find(|(candidate, _)| *candidate == control)
            .expect("the control")
            .1;
        (
            FRAME.x + place.x + (place.width / 2) as i32,
            FRAME.y + place.y + (place.height / 2) as i32,
        )
    };

    // A press that is let go somewhere else does nothing.
    let freeze = middle_of(OverlayControl::ToggleFrozen);
    send(&rig, id, WM_LBUTTONDOWN, freeze);
    send(&rig, id, WM_LBUTTONUP, (FRAME.x + 60, FRAME.y + 120));
    rig.run_for(Duration::from_millis(300), || {});
    let info = rig.engine.overlay(id).expect("overlay");
    assert!(!info.frozen && info.config.frame == FRAME);
    assert!(!rig.probe(id).dragging);

    // Freeze, and the overlay keeps its picture.
    send(&rig, id, WM_LBUTTONDOWN, freeze);
    send(&rig, id, WM_LBUTTONUP, freeze);
    let frozen = rig.wait_until(
        PATIENCE,
        || {},
        |rig| rig.engine.overlay(id).is_ok_and(|info| info.frozen),
    );
    assert!(frozen, "the first control freezes the overlay");
    let settled = rig.wait_until(PATIENCE, || {}, |rig| !rig.probe(id).owed_picture);
    assert!(
        settled,
        "and the overlay stays on the picture it shows: {:?}, {:?}",
        rig.probe(id),
        rig.stats()
    );
    assert!(rig.shows(id, SOURCE_COLOR));
    assert_eq!(rig.probe(id).frame, FRAME, "a control does not move it");

    // The controls go while the overlay is dragged and come back after.
    press(&mut rig, id, (FRAME.x + 60, FRAME.y + 120));
    assert!(!rig.probe(id).controls_shown);
    release(&mut rig, id, (FRAME.x + 60, FRAME.y + 120));
    assert!(rig.wait_until(PATIENCE, || {}, |rig| rig.probe(id).controls_shown));

    // Close.
    let close = middle_of(OverlayControl::Close);
    send(&rig, id, WM_LBUTTONDOWN, close);
    send(&rig, id, WM_LBUTTONUP, close);
    let closed = rig.wait_until(PATIENCE, || {}, |rig| rig.engine.overlay(id).is_err());
    assert!(closed, "the last control closes the overlay");
    assert_eq!(rig.stats().live_surfaces, 0);
}

#[test]
fn an_overlay_the_mouse_passes_through_shows_no_controls() {
    if !capture_available() {
        return;
    }
    let _pointer = pointer_at((FRAME.x + 60, FRAME.y + 120));
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let id = rig.overlay_of(&window, FRAME).id;
    send(&rig, id, WM_MOUSEMOVE, (FRAME.x + 60, FRAME.y + 120));
    assert!(rig.wait_until(PATIENCE, || {}, |rig| rig.probe(id).controls_shown));

    // The control that lets the mouse through takes the controls with it.
    let scale = rig.probe(id).scale_percent;
    let layout = ControlLayout::for_surface(Size::new(FRAME.width, FRAME.height), scale)
        .expect("room for the controls");
    let place = layout.buttons[1].1;
    let through = (
        FRAME.x + place.x + (place.width / 2) as i32,
        FRAME.y + place.y + (place.height / 2) as i32,
    );
    send(&rig, id, WM_LBUTTONDOWN, through);
    send(&rig, id, WM_LBUTTONUP, through);
    let passes = rig.wait_until(PATIENCE, || {}, |rig| rig.probe(id).click_through);
    assert!(passes, "the middle control lets the mouse through");
    assert!(!rig.probe(id).controls_shown);
    assert!(
        rig.engine
            .overlay(id)
            .is_ok_and(|info| info.config.click_through)
    );
}
