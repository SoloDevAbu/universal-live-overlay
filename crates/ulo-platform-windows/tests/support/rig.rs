//! The engine on the real Windows backend, for integration tests.

use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use ulo_core::engine::{
    BackendEvent, CaptureTarget, CreateOverlay, Engine, EngineSettings, EventSink, OverlayId,
    OverlayInfo, OverlayPatch,
};
use ulo_core::{Rect, RefreshRate};
use ulo_platform_windows::diagnostics::Image;
use ulo_platform_windows::overlay::pump_messages;
use ulo_platform_windows::{BackendStats, SurfaceProbe, WindowsBackend, is_capture_supported};

use super::{SourceWindow, close_to};

/// How long a test waits for something that normally takes a few frames.
pub const PATIENCE: Duration = Duration::from_secs(10);

/// Whether the tests can run. On the CI runner, which is known to support
/// Windows Graphics Capture, a missing capture is a failure, so the tests
/// cannot quietly stop testing.
pub fn capture_available() -> bool {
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

/// An engine on a Windows backend of its own, with the backend's events at hand.
pub struct Rig {
    pub engine: Engine<WindowsBackend>,
    events: Receiver<BackendEvent>,
}

impl Rig {
    pub fn new() -> Self {
        let (sender, events) = mpsc::channel();
        let backend = WindowsBackend::new(EventSink::new(move |event| {
            let _ = sender.send(event);
        }));
        Self {
            engine: Engine::new(backend, EngineSettings::default()),
            events,
        }
    }

    /// Hands the engine what the backend reported, as the app's event
    /// thread does, and keeps the test's own windows responsive.
    pub fn pump(&mut self) {
        pump_messages();
        while let Ok(event) = self.events.try_recv() {
            self.engine.handle_event(event);
        }
    }

    pub fn stats(&self) -> BackendStats {
        self.engine.backend().stats()
    }

    pub fn probe(&self, overlay: OverlayId) -> SurfaceProbe {
        self.engine
            .backend()
            .probe(overlay)
            .expect("the overlay has a window")
    }

    pub fn presented(&self, overlay: OverlayId) -> u64 {
        self.probe(overlay).frames_presented
    }

    pub fn picture(&self, overlay: OverlayId) -> Option<Image> {
        self.engine.backend().read_back(overlay)
    }

    /// Whether the middle of the overlay's last presented picture has `color`.
    pub fn shows(&self, overlay: OverlayId, color: [u8; 3]) -> bool {
        self.picture(overlay).is_some_and(|image| {
            let size = image.size();
            image
                .rgba(size.width / 2, size.height / 2)
                .is_some_and(|pixel| close_to(pixel, color, 3))
        })
    }

    /// A 60 FPS overlay of `window` at `frame`, not hidden from captures.
    pub fn overlay_of(&mut self, window: &SourceWindow, frame: Rect) -> OverlayInfo {
        self.engine
            .create_overlay(&window_request(window, frame))
            .expect("create overlay")
    }

    pub fn update(&mut self, overlay: OverlayId, patch: OverlayPatch) -> OverlayInfo {
        self.engine
            .update_overlay(overlay, &patch)
            .expect("update overlay")
    }

    /// Runs `tick` and the event pump about every 20 ms until `done` says
    /// so. Returns `false` when `timeout` passed first.
    pub fn wait_until(
        &mut self,
        timeout: Duration,
        mut tick: impl FnMut(),
        mut done: impl FnMut(&mut Self) -> bool,
    ) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            self.pump();
            if done(self) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tick();
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Lets `duration` pass with the event pump running and `tick` called
    /// about every 20 ms.
    pub fn run_for(&mut self, duration: Duration, tick: impl FnMut()) {
        self.wait_until(duration, tick, |_| false);
    }
}

pub fn window_request(window: &SourceWindow, frame: Rect) -> CreateOverlay {
    let mut request = CreateOverlay::of(CaptureTarget::window(window.id()));
    request.frame = Some(frame);
    request.refresh_rate = Some(RefreshRate::Fps60);
    request.exclude_from_capture = Some(false);
    request
}
