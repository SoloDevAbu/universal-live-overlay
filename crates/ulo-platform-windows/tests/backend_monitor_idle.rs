//! An overlay of a whole monitor on a desktop that stands still. The
//! overlay sits on the monitor it shows, so every frame it presents makes
//! the system compose that monitor again. This must not be taken for a
//! change of the monitor, or the overlay would feed itself new frames for
//! ever and never go idle.
//!
//! One test per process: it counts frames of the real screen.
#![cfg(windows)]

mod support;

use std::io::Write;
use std::time::{Duration, Instant};

use support::next_frame_within;
use support::rig::{PATIENCE, Rig, capture_available};
use ulo_core::engine::{CaptureTarget, CreateOverlay};
use ulo_core::{Rect, RefreshRate};
use ulo_platform_windows::capture::{primary_monitor, reports_changed_regions};
use ulo_platform_windows::{AdapterPreference, CaptureOptions, GpuDevice, WgcSession};

const WINDOW: Duration = Duration::from_secs(2);

/// How many frames an independent capture of the primary monitor gets in
/// [`WINDOW`] while nothing of ours is on screen: what the desktop does by
/// itself.
fn frames_of_the_desktop_alone() -> u64 {
    let gpu = GpuDevice::new(AdapterPreference::Auto).expect("create device");
    let mut session = WgcSession::start(
        &gpu,
        ulo_platform_windows::CaptureTarget::Monitor(primary_monitor()),
        CaptureOptions::default(),
    )
    .expect("capture the monitor");
    // The first frame comes at once and says nothing.
    let _ = next_frame_within(&mut session, Duration::from_millis(500), || {});
    let deadline = Instant::now() + WINDOW;
    let mut frames = 0;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        if let Ok(Some(_)) = next_frame_within(&mut session, left, || {}) {
            frames += 1;
        }
    }
    frames
}

#[test]
fn an_overlay_of_a_still_monitor_does_not_feed_itself() {
    if !capture_available() {
        return;
    }
    if !reports_changed_regions() {
        // Before Windows 11 24H2 the system does not say what changed in a
        // frame, and the overlay cannot tell its own frames from the rest.
        let _ = writeln!(
            std::io::stdout(),
            "SKIPPED: this Windows does not report changed regions"
        );
        return;
    }
    let alone = frames_of_the_desktop_alone();

    let mut rig = Rig::new();
    let primary = rig
        .engine
        .list_sources()
        .expect("sources")
        .monitors
        .into_iter()
        .find(|monitor| monitor.primary)
        .expect("a primary monitor");
    let mut request = CreateOverlay::of(CaptureTarget::monitor(primary.id));
    request.frame = Some(Rect::new(40, 40, 320, 180));
    request.refresh_rate = Some(RefreshRate::Fps60);
    let overlay = rig.engine.create_overlay(&request).expect("create").id;
    assert!(rig.wait_until(PATIENCE, || {}, |rig| rig.presented(overlay) >= 1));
    // The overlay's own appearance is a change of the monitor. Let it pass.
    rig.run_for(Duration::from_millis(500), || {});

    let before = rig.stats().frames_fetched;
    rig.run_for(WINDOW, || {});
    let fetched = rig.stats().frames_fetched - before;
    let ignored = rig.stats().frames_ignored;
    let _ = writeln!(
        std::io::stdout(),
        "last change handed on: {:?}, monitor at {:?}",
        rig.stats().last_monitor_change,
        primary.bounds
    );
    let _ = writeln!(
        std::io::stdout(),
        "monitor overlay on a still desktop, {WINDOW:?}: {fetched} frames fetched, \
         {alone} frames from the desktop alone, {ignored} ignored as the overlay's own"
    );
    // A loop would run at the refresh rate: about 100 frames or more here.
    assert!(
        fetched <= alone + 30,
        "the overlay keeps its own source busy: {fetched} frames in {WINDOW:?}, \
         the desktop alone made {alone}"
    );
}
