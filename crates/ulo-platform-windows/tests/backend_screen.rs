//! What overlays look like to a screen capture. A second, independent
//! capture of the monitor plays the part of this app's own captures and of
//! other recording applications: Windows treats them all alike.
//!
//! One test per process: it reads the real screen, and overlays of other
//! tests must not be in the way.
#![cfg(windows)]

mod support;

use std::time::{Duration, Instant};

use support::rig::{PATIENCE, Rig, capture_available, window_request};
use support::{SOURCE_COLOR, SourceWindow, close_to, next_frame_within};
use ulo_core::Rect;
use ulo_core::engine::{CaptureTarget, CreateOverlay};
use ulo_platform_windows::capture::primary_monitor;
use ulo_platform_windows::diagnostics::read_texture;
use ulo_platform_windows::{AdapterPreference, CaptureOptions, GpuDevice, WgcSession};

/// Looks at the primary monitor the way any capture does.
struct Observer {
    gpu: GpuDevice,
    session: WgcSession,
}

impl Observer {
    fn start() -> Self {
        let gpu = GpuDevice::new(AdapterPreference::Auto).expect("create device");
        let session = WgcSession::start(
            &gpu,
            ulo_platform_windows::CaptureTarget::Monitor(primary_monitor()),
            CaptureOptions::default(),
        )
        .expect("capture the monitor");
        Self { gpu, session }
    }

    /// Waits until the screen at `point` has `color`, or no longer has it.
    /// `tick` runs between looks and must keep the screen changing, because
    /// a monitor is only captured anew when something on it changes.
    fn sees(
        &mut self,
        point: (u32, u32),
        color: [u8; 3],
        wanted: bool,
        mut tick: impl FnMut(),
    ) -> bool {
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            let frame = next_frame_within(&mut self.session, Duration::from_millis(500), &mut tick)
                .expect("capture");
            let Some(frame) = frame else {
                continue;
            };
            let image = read_texture(&self.gpu, &frame.texture).expect("read back");
            let Some(pixel) = image.rgba(point.0, point.1) else {
                panic!("{point:?} is not on the primary monitor");
            };
            if close_to(pixel, color, 3) == wanted {
                return true;
            }
        }
        false
    }
}

#[test]
fn overlays_are_on_screen_and_stay_out_of_captures_of_a_monitor() {
    if !capture_available() {
        return;
    }
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let primary = rig
        .engine
        .list_sources()
        .expect("sources")
        .monitors
        .into_iter()
        .find(|monitor| monitor.primary)
        .expect("a primary monitor");
    let (width, height) = (primary.bounds.width as i32, primary.bounds.height as i32);
    // Bottom right, clear of the source window and of the taskbar.
    let frame = Rect::new(width - 260, height - 230, 200, 150);
    let centre = ((frame.x + 100) as u32, (frame.y + 75) as u32);

    // An overlay that lets the mouse through and may be seen by captures.
    let mut request = window_request(&window, frame);
    request.click_through = Some(true);
    let overlay = rig.engine.create_overlay(&request).expect("create").id;
    assert!(rig.wait_until(
        PATIENCE,
        || window.repaint(),
        |rig| rig.shows(overlay, SOURCE_COLOR)
    ));
    let probe = rig.probe(overlay);
    assert!(probe.click_through && !probe.excluded_from_capture);

    let mut observer = Observer::start();
    assert!(
        observer.sees(centre, SOURCE_COLOR, true, || window.repaint()),
        "a click-through overlay is on screen with its picture"
    );

    // A second overlay shows the monitor itself. From now on no overlay may
    // be part of a capture, or the monitor's overlay would show overlays.
    let mut monitor_request = CreateOverlay::of(CaptureTarget::monitor(primary.id));
    monitor_request.frame = Some(Rect::new(20, height - 230, 200, 150));
    monitor_request.exclude_from_capture = Some(false);
    let monitor_overlay = rig
        .engine
        .create_overlay(&monitor_request)
        .expect("create")
        .id;
    assert!(rig.probe(overlay).excluded_from_capture);
    assert!(rig.probe(monitor_overlay).excluded_from_capture);
    assert!(
        observer.sees(centre, SOURCE_COLOR, false, || window.repaint()),
        "an overlay is not captured while a monitor is being captured"
    );
    rig.pump();
    assert!(
        rig.shows(overlay, SOURCE_COLOR),
        "it still shows its source"
    );

    // Without the monitor capture the overlay follows its own setting again.
    rig.engine.close_overlay(monitor_overlay).expect("close");
    assert!(!rig.probe(overlay).excluded_from_capture);
    assert!(
        observer.sees(centre, SOURCE_COLOR, true, || window.repaint()),
        "the overlay can be captured again"
    );
}
