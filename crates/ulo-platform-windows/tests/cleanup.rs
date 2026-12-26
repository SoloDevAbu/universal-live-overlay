//! Resource cleanup: sessions are started and stopped a hundred times and the
//! process must end up where it began.
//!
//! One test per process, so nothing else changes the counters being compared.
#![cfg(windows)]

mod support;

use std::collections::BTreeMap;
use std::io::Write;
use std::time::Duration;

use support::{SourceWindow, handle_census};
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

/// Slack per kind of kernel object for what the system does on its own
/// account, such as starting and retiring thread pool threads. A leak of one
/// object per cycle is 100.
const HANDLE_SLACK: u32 = 12;
const USER_OBJECT_SLACK: u32 = 4;
const MEMORY_SLACK_BYTES: u64 = 24 * 1024 * 1024;

/// Windows Graphics Capture itself keeps connections to the system's capture
/// service open after a session is closed. They show up as "ALPC Port"
/// handles and are outside this crate's control, so they are counted
/// separately and held to what the system is known to keep per session.
const SYSTEM_PORT_KIND: &str = "ALPC Port";
const SYSTEM_PORTS_PER_CAPTURE: u32 = 1;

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

#[derive(Debug)]
struct Counters {
    process: ProcessSnapshot,
    handles: BTreeMap<String, u32>,
}

/// Lets deferred releases happen, then reads the counters.
fn settle(gpu: &GpuDevice) -> Counters {
    pump_messages();
    // SAFETY: plain COM call on the thread that owns the context. Direct3D
    // frees released objects when the context is flushed.
    unsafe { gpu.context().Flush() };
    std::thread::sleep(Duration::from_millis(300));
    pump_messages();
    Counters {
        process: ProcessSnapshot::take().expect("snapshot"),
        handles: handle_census(),
    }
}

fn assert_returned(what: &str, before: &Counters, after: &Counters, system_ports_allowed: u32) {
    // Written straight to the log, where the test harness shows it for
    // passing tests too: the counts are worth seeing on every run.
    let changes: Vec<String> = after
        .handles
        .iter()
        .filter_map(|(kind, &count)| {
            let change =
                i64::from(count) - i64::from(before.handles.get(kind).copied().unwrap_or(0));
            (change != 0).then(|| format!("{kind} {change:+}"))
        })
        .collect();
    let _ = writeln!(
        std::io::stdout(),
        "{what}, {CYCLES} cycles: handle changes [{}], private bytes {} -> {}",
        changes.join(", "),
        before.process.private_bytes,
        after.process.private_bytes
    );
    for (kind, &count) in &after.handles {
        let started_with = before.handles.get(kind).copied().unwrap_or(0);
        let allowed = if kind == SYSTEM_PORT_KIND {
            system_ports_allowed
        } else {
            0
        };
        assert!(
            count <= started_with + allowed + HANDLE_SLACK,
            "{what}: {kind} handles grew from {started_with} to {count}"
        );
    }
    let (before, after) = (&before.process, &after.process);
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
    assert_returned("synthetic sessions", &before, &after, 0);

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
    assert_returned(
        "capture sessions",
        &before,
        &after,
        SYSTEM_PORTS_PER_CAPTURE * CYCLES as u32,
    );
}
