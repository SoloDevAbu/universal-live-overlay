//! An overlay of a whole monitor on a desktop that stands still. The
//! overlay sits on the monitor it shows, so every frame it presents makes
//! the system compose that monitor again. This must not be taken for a
//! change of the monitor, or the overlay would feed itself new frames for
//! ever and never go idle. Checked both ways: by what newer Windows versions
//! say has changed, and by comparing frames, as older versions need.
//!
//! One test per process: it counts frames of the real screen.
#![cfg(windows)]

mod support;

use std::io::Write;
use std::time::{Duration, Instant};

use support::rig::{PATIENCE, Rig, capture_available};
use support::{SourceWindow, next_frame_within};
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

/// Shows the primary monitor in an overlay on it and counts the frames of
/// the monitor that reach the overlay while the desktop stands still.
fn frames_of_a_still_desktop(rig: &mut Rig, how: &str, alone: u64) {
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

    let before = (rig.stats(), rig.presented(overlay));
    rig.run_for(WINDOW, || {});
    let after = (rig.stats(), rig.presented(overlay));
    let fetched = after.0.frames_fetched - before.0.frames_fetched;
    let ignored = after.0.frames_ignored - before.0.frames_ignored;
    let presented = after.1 - before.1;
    let _ = writeln!(
        std::io::stdout(),
        "last change handed on: {:?}, monitor at {:?}",
        after.0.last_monitor_change,
        primary.bounds
    );
    let _ = writeln!(
        std::io::stdout(),
        "monitor overlay on a still desktop ({how}), {WINDOW:?}: {fetched} frames fetched, \
         {presented} presented, {alone} frames from the desktop alone, {ignored} ignored as \
         the overlay's own, {} since the start",
        after.0.frames_ignored
    );
    // A loop would run at the refresh rate: about 100 frames or more here.
    assert!(
        fetched <= alone + 30,
        "the overlay keeps its own source busy ({how}): {fetched} frames in {WINDOW:?}, \
         the desktop alone made {alone}"
    );

    // What does change on the monitor still reaches the overlay, and then it
    // comes to rest again.
    let before = rig.presented(overlay);
    let window = SourceWindow::show();
    assert!(
        rig.wait_until(PATIENCE, || {}, |rig| rig.presented(overlay) > before),
        "a new window on the monitor is shown ({how})"
    );
    // Longer than the window's opening animation.
    rig.run_for(Duration::from_millis(1500), || {});
    let before = rig.stats().frames_fetched;
    rig.run_for(WINDOW, || {});
    let fetched = rig.stats().frames_fetched - before;
    assert!(
        fetched <= alone + 30,
        "the overlay does not come to rest ({how}): {fetched} frames in {WINDOW:?}"
    );
    window.close();
    rig.engine.close_overlay(overlay).expect("close");
}

#[test]
fn an_overlay_of_a_still_monitor_does_not_feed_itself() {
    if !capture_available() {
        return;
    }
    let alone = frames_of_the_desktop_alone();
    let mut rig = Rig::new();
    if reports_changed_regions() {
        frames_of_a_still_desktop(&mut rig, "told what changed", alone);
        rig.run_for(Duration::from_millis(500), || {});
        assert_eq!(rig.stats().echoes_found, 0, "nothing had to be compared");
    }
    // As on Windows 10 and Windows 11 before 24H2, where the frames have to
    // be compared.
    rig.engine.backend().ignore_changed_regions();
    frames_of_a_still_desktop(&mut rig, "comparing frames", alone);
    assert!(
        rig.stats().echoes_found > 0,
        "the overlay's own frames were found by comparing them"
    );
}
