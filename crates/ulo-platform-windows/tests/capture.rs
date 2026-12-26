//! Real capture with Windows Graphics Capture: a window with known content is
//! captured, and its pixels are followed to the overlay's swap chain.
//!
//! These tests need a desktop session. On a developer machine whose Windows
//! build has no Windows Graphics Capture they report that and pass without
//! testing. On the CI runner, which is known to support it, that is a failure,
//! so the tests cannot quietly stop testing.
#![cfg(windows)]

mod support;

use std::time::Duration;

use support::{SOURCE_COLOR, SourceWindow, close_to, next_frame_within};
use ulo_platform_windows::capture::primary_monitor;
use ulo_platform_windows::diagnostics::read_texture;
use ulo_platform_windows::overlay::pump_messages;
use ulo_platform_windows::{
    AdapterPreference, CaptureOptions, CaptureTarget, FrameSource, GpuDevice, Overlay,
    OverlayConfig, PlatformError, WgcSession, WindowRect, is_capture_supported,
};

const FRAME_TIMEOUT: Duration = Duration::from_secs(10);

fn capture_available() -> bool {
    if is_capture_supported() {
        return true;
    }
    assert!(
        std::env::var_os("GITHUB_ACTIONS").is_none(),
        "Windows Graphics Capture must be available on the CI runner"
    );
    eprintln!("SKIPPED: Windows Graphics Capture is not supported on this machine");
    false
}

fn gpu() -> GpuDevice {
    GpuDevice::new(AdapterPreference::Auto).expect("create device")
}

#[test]
fn a_captured_window_frame_has_the_windows_pixels() {
    if !capture_available() {
        return;
    }
    let gpu = gpu();
    let window = SourceWindow::show();
    let mut session = WgcSession::start(
        &gpu,
        CaptureTarget::Window(window.hwnd),
        CaptureOptions::default(),
    )
    .expect("start capture");

    let frame = next_frame_within(&mut session, FRAME_TIMEOUT, || window.repaint())
        .expect("capture")
        .expect("a frame within the timeout");
    assert!(!frame.content_size.is_empty());
    assert!(frame.content_size.width <= frame.texture_size.width);
    assert!(frame.content_size.height <= frame.texture_size.height);

    let image = read_texture(&gpu, &frame.texture).expect("read back");
    let (x, y) = (frame.content_size.width / 2, frame.content_size.height / 2);
    let pixel = image.rgba(x, y).expect("inside the frame");
    assert!(
        close_to(pixel, SOURCE_COLOR, 2),
        "centre pixel {pixel:?} is not {SOURCE_COLOR:?}"
    );
}

#[test]
fn a_captured_window_reaches_the_overlay() {
    if !capture_available() {
        return;
    }
    let gpu = gpu();
    let window = SourceWindow::show();
    let session = WgcSession::start(
        &gpu,
        CaptureTarget::Window(window.hwnd),
        CaptureOptions::default(),
    )
    .expect("start capture");
    let rect = WindowRect {
        x: 600,
        y: 80,
        width: 240,
        height: 180,
    };
    let mut overlay = Overlay::new(&gpu, session, OverlayConfig::new(rect)).expect("overlay");

    let deadline = std::time::Instant::now() + FRAME_TIMEOUT;
    let mut drawn = false;
    while !drawn && std::time::Instant::now() < deadline {
        window.repaint();
        support::wait_for_wake(overlay.source(), Duration::from_millis(100));
        drawn = overlay.draw_next().expect("draw").is_some();
    }
    assert!(drawn, "no captured frame was drawn within the timeout");

    let buffer = overlay.surface().back_buffer().expect("back buffer");
    let image = read_texture(&gpu, &buffer).expect("read back");
    let pixel = image.rgba(120, 90).expect("inside the overlay");
    assert!(
        close_to(pixel, SOURCE_COLOR, 2),
        "overlay centre {pixel:?} is not {SOURCE_COLOR:?}"
    );

    // Presenting a captured frame must work too.
    window.repaint();
    support::wait_for_wake(overlay.source(), Duration::from_secs(2));
    overlay.render_next().expect("present");
}

#[test]
fn a_monitor_can_be_captured() {
    if !capture_available() {
        return;
    }
    let gpu = gpu();
    let mut session = WgcSession::start(
        &gpu,
        CaptureTarget::Monitor(primary_monitor()),
        CaptureOptions::default(),
    )
    .expect("start capture");
    // A monitor only yields a frame when something on it changes.
    let window = SourceWindow::show();
    let frame = next_frame_within(&mut session, FRAME_TIMEOUT, || window.repaint())
        .expect("capture")
        .expect("a frame within the timeout");
    assert!(!frame.content_size.is_empty());
    assert_eq!(frame.texture_size, session.source_size());
}

#[test]
fn closing_the_captured_window_is_reported() {
    if !capture_available() {
        return;
    }
    let gpu = gpu();
    let window = SourceWindow::show();
    let mut session = WgcSession::start(
        &gpu,
        CaptureTarget::Window(window.hwnd),
        CaptureOptions::default(),
    )
    .expect("start capture");
    assert!(!session.is_source_lost());
    window.close();

    let deadline = std::time::Instant::now() + FRAME_TIMEOUT;
    let mut lost = false;
    while !lost && std::time::Instant::now() < deadline {
        support::wait_for_wake(&session, Duration::from_millis(100));
        pump_messages();
        lost = matches!(session.next_frame(), Err(PlatformError::SourceLost));
    }
    assert!(lost, "the closed window was not reported as a lost source");
    assert!(session.is_source_lost());
}

#[test]
fn a_window_that_does_not_exist_cannot_be_captured() {
    if !capture_available() {
        return;
    }
    let gpu = gpu();
    let window = SourceWindow::show();
    let hwnd = window.hwnd;
    window.close();
    let result = WgcSession::start(&gpu, CaptureTarget::Window(hwnd), CaptureOptions::default());
    assert!(matches!(result, Err(PlatformError::SourceLost)));
}
