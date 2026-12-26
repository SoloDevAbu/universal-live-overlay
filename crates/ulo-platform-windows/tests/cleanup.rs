//! Resource cleanup: sessions are started and stopped a hundred times and the
//! process must end up where it began.
//!
//! One test per process, so nothing else changes the counters being compared.
#![cfg(windows)]

mod support;

use std::time::Duration;

use support::SourceWindow;
use ulo_platform_windows::metrics::ProcessSnapshot;
use ulo_platform_windows::overlay::pump_messages;
use ulo_platform_windows::{
    AdapterPreference, CaptureOptions, CaptureTarget, GpuDevice, Overlay, OverlayConfig, PixelSize,
    SyntheticPattern, SyntheticSource, WgcSession, WindowRect, is_capture_supported,
};

const CYCLES: usize = 100;
const WARM_UP_CYCLES: usize = 10;
/// One leaked 1280x720 frame per cycle would be 350 MB over the test.
const SOURCE_SIZE: PixelSize = PixelSize::new(1280, 720);
const RECT: WindowRect = WindowRect {
    x: 60,
    y: 60,
    width: 320,
    height: 180,
};

/// Slack for what the system does on its own account, such as starting and
/// retiring thread pool threads. A leak of one object per cycle is 100.
const HANDLE_SLACK: u32 = 24;
const USER_OBJECT_SLACK: u32 = 4;
const MEMORY_SLACK_BYTES: u64 = 24 * 1024 * 1024;

fn synthetic_cycle(gpu: &GpuDevice) {
    let source =
        SyntheticSource::new(gpu, SOURCE_SIZE, 60, SyntheticPattern::MovingBar).expect("source");
    let mut overlay = Overlay::new(gpu, source, OverlayConfig::new(RECT)).expect("overlay");
    for _ in 0..3 {
        overlay.render_next().expect("render");
    }
}

fn capture_cycle(gpu: &GpuDevice, window: &SourceWindow) {
    let session = WgcSession::start(
        gpu,
        CaptureTarget::Window(window.hwnd),
        CaptureOptions::default(),
    )
    .expect("start capture");
    let mut overlay = Overlay::new(gpu, session, OverlayConfig::new(RECT)).expect("overlay");
    window.repaint();
    support::wait_for_wake(overlay.source(), Duration::from_millis(500));
    overlay.render_next().expect("render");
}

/// Lets deferred releases happen before counters are read.
fn settle(gpu: &GpuDevice) -> ProcessSnapshot {
    pump_messages();
    // SAFETY: plain COM call on the thread that owns the context. Direct3D
    // frees released objects when the context is flushed.
    unsafe { gpu.context().Flush() };
    std::thread::sleep(Duration::from_millis(300));
    pump_messages();
    ProcessSnapshot::take().expect("snapshot")
}

fn assert_returned(what: &str, before: &ProcessSnapshot, after: &ProcessSnapshot) {
    eprintln!(
        "{what}: handles {} -> {}, user objects {} -> {}, private bytes {} -> {}",
        before.handles,
        after.handles,
        before.user_objects,
        after.user_objects,
        before.private_bytes,
        after.private_bytes
    );
    assert!(
        after.handles <= before.handles + HANDLE_SLACK,
        "{what}: handles grew from {} to {}",
        before.handles,
        after.handles
    );
    assert!(
        after.user_objects <= before.user_objects + USER_OBJECT_SLACK,
        "{what}: window objects grew from {} to {}",
        before.user_objects,
        after.user_objects
    );
    assert!(
        after.private_bytes <= before.private_bytes + MEMORY_SLACK_BYTES,
        "{what}: private memory grew from {} to {} bytes",
        before.private_bytes,
        after.private_bytes
    );
}

#[test]
fn a_hundred_sessions_leave_nothing_behind() {
    let gpu = GpuDevice::new(AdapterPreference::Auto).expect("create device");

    for _ in 0..WARM_UP_CYCLES {
        synthetic_cycle(&gpu);
    }
    let before = settle(&gpu);
    for _ in 0..CYCLES {
        synthetic_cycle(&gpu);
    }
    let after = settle(&gpu);
    assert_returned("synthetic sessions", &before, &after);

    if !is_capture_supported() {
        assert!(
            std::env::var_os("GITHUB_ACTIONS").is_none(),
            "Windows Graphics Capture must be available on the CI runner"
        );
        eprintln!("SKIPPED: Windows Graphics Capture is not supported on this machine");
        return;
    }
    let window = SourceWindow::show();
    for _ in 0..WARM_UP_CYCLES {
        capture_cycle(&gpu, &window);
    }
    let before = settle(&gpu);
    for _ in 0..CYCLES {
        capture_cycle(&gpu, &window);
    }
    let after = settle(&gpu);
    assert_returned("capture sessions", &before, &after);
}
