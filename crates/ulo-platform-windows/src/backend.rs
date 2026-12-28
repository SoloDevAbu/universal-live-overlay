//! The Windows implementation of the capture engine's platform traits.
//!
//! ```text
//!  Engine (worker threads)                     overlay thread (crate::runtime)
//!    WindowsBackend ──┐
//!    WindowsSession ──┼── job + wake ────────►  windows, swap chains,
//!    WindowsSurface ──┘◄─ result ────────────   capture sessions, device
//! ```
//!
//! The three types here are handles. Each call sends a job to the overlay
//! thread and waits for its result, which the engine's rules allow: it calls
//! from worker threads, one call at a time. Frames never pass through here.
//!
//! How the rules of [`ulo_core::engine`] are kept on Windows:
//!
//! - **Sharing.** A capture session is only started by `start_session`. Its
//!   tuning, a hidden overlay or a new crop never restart it, because
//!   Windows keeps a system handle for every session ever started.
//! - **No demand, no work.** Without demand the thread stops taking frames.
//!   The frame pool is full after two and the system then copies nothing.
//!   When demand returns the pool is given new buffers, which makes the
//!   system deliver the source as it is now.
//! - **Pacing.** Each overlay has a `FramePacer`. A frame that comes too
//!   early is kept, not dropped, and drawn when it is due, unless a newer
//!   one replaces it: the last frame before a source stops changing must
//!   still reach the screen. Windows Graphics Capture is silent while a
//!   source stands still, so there is nothing for `AdaptiveRate` to slow down.
//! - **Reuse.** Released windows wait in a `SurfacePool` with their buffers
//!   shrunk, and are cleared before the next overlay gets them.
//! - **Self-capture.** Windows can only keep a window out of every capture
//!   or none. While a monitor is being captured, every overlay is therefore
//!   kept out of all captures, whatever its own setting says; when the last
//!   monitor capture stops, each overlay goes back to its own setting.
//!   Captures of a window never contain an overlay.
//! - **Device loss.** The overlay thread builds a new device and new swap
//!   chains and reports every session as ended with `DeviceLost`.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use ulo_core::Size;
use ulo_core::desktop::DesktopLayout;
use ulo_core::engine::{
    BackendCapabilities, BackendError, CaptureBackend, CaptureSession, CaptureTarget, EventSink,
    OverlayId, OverlaySurface, PermissionState, SensitiveText, SessionEndReason, SessionId,
    SessionKey, SessionTuning, SourceInfo, SourceList, SurfaceSpec,
};

use crate::diagnostics::Image;
use crate::runtime::{self, BackendStats, Link, Presentation, SharedTitle, SurfaceProbe};

/// Capture and overlays on Windows, for [`ulo_core::engine::Engine`].
#[derive(Debug)]
pub struct WindowsBackend {
    /// `None` when the overlay thread could not be started. The backend
    /// then reports that capture is not available instead of failing later.
    link: Option<Link>,
    thread: Option<JoinHandle<()>>,
    capabilities: BackendCapabilities,
}

/// A running capture of one monitor or window.
#[derive(Debug)]
pub struct WindowsSession {
    id: SessionId,
    source_size: Size,
    ended: Arc<AtomicU8>,
    title: SharedTitle,
    link: Link,
}

/// One overlay window.
#[derive(Debug)]
pub struct WindowsSurface {
    key: u32,
    link: Link,
}

impl WindowsBackend {
    /// Starts the overlay thread. Nothing else is created yet: the graphics
    /// device comes with the first overlay, so an app that shows none pays
    /// for none.
    pub fn new(events: EventSink) -> Self {
        match runtime::spawn(events) {
            Ok((link, thread, capabilities)) => Self {
                link: Some(link),
                thread: Some(thread),
                capabilities,
            },
            Err(error) => {
                tracing::error!(%error, "could not start the overlay thread");
                Self {
                    link: None,
                    thread: None,
                    capabilities: BackendCapabilities::NONE,
                }
            }
        }
    }

    fn link(&self) -> Result<&Link, BackendError> {
        self.link.as_ref().ok_or(BackendError::Unsupported)
    }

    /// Counts of what the backend holds and has done.
    pub fn stats(&self) -> BackendStats {
        self.link()
            .and_then(|link| link.call(|runtime| runtime.stats()))
            .unwrap_or_default()
    }

    /// The overlay's window as the system has it, for tests.
    pub fn probe(&self, overlay: OverlayId) -> Option<SurfaceProbe> {
        self.link()
            .and_then(|link| link.call(move |runtime| runtime.probe(overlay)))
            .ok()
            .flatten()
    }

    /// Copies the picture the overlay shows, for tests: what it presented
    /// last. The live frame path never reads pixels back.
    pub fn read_back(&self, overlay: OverlayId) -> Option<Image> {
        self.link()
            .and_then(|link| link.call(move |runtime| runtime.read_back(overlay)))
            .ok()
            .flatten()
    }

    /// Starts or stops keeping a record of every presented frame, and
    /// returns what was recorded so far. For benchmarks; off by default.
    pub fn record_presentations(&self, record: bool) -> Vec<Presentation> {
        self.link()
            .and_then(|link| link.call(move |runtime| runtime.record_presentations(record)))
            .unwrap_or_default()
    }

    /// From the next capture on, behaves like on a Windows that does not say
    /// what changed in a frame (before Windows 11 24H2), for tests.
    pub fn ignore_changed_regions(&self) {
        if let Ok(link) = self.link() {
            let _ = link.call(|runtime| runtime.ignore_changed_regions());
        }
    }

    /// Behaves as if the graphics device had just been lost, for tests: the
    /// device and every swap chain are replaced and every session ends with
    /// [`SessionEndReason::DeviceLost`].
    pub fn simulate_device_loss(&self) {
        if let Ok(link) = self.link() {
            let _ = link.call(|runtime| runtime.device_lost());
        }
    }
}

impl Drop for WindowsBackend {
    fn drop(&mut self) {
        if let Some(link) = self.link.take() {
            let _ = link.call(|runtime| runtime.quit());
        }
        if let Some(thread) = self.thread.take() {
            // The windows are destroyed on their own thread before the
            // process moves on.
            let _ = thread.join();
        }
    }
}

impl CaptureBackend for WindowsBackend {
    type Session = WindowsSession;
    type Surface = WindowsSurface;

    fn finish_input(&mut self, timeout: Duration) {
        // Without a thread there never was any input.
        if let Some(link) = &self.link {
            let _ = link.call(move |runtime| runtime.finish_input(timeout));
        }
    }

    fn capabilities(&self) -> BackendCapabilities {
        self.capabilities
    }

    fn permission(&self) -> PermissionState {
        // Windows asks for no permission to capture the screen.
        PermissionState::Granted
    }

    fn request_permission(&mut self) -> PermissionState {
        PermissionState::Granted
    }

    fn desktop_layout(&mut self) -> Option<DesktopLayout> {
        // Asked on the overlay thread, which sees every monitor in its own
        // pixels whatever the process is set to. No window is read.
        self.link()
            .ok()?
            .call(|_| crate::sources::desktop_layout())
            .ok()
    }

    fn list_sources(&mut self) -> Result<SourceList, BackendError> {
        self.link()?.call(|runtime| runtime.list_sources())
    }

    fn source_info(&mut self, target: CaptureTarget) -> Result<SourceInfo, BackendError> {
        self.link()?
            .call(move |runtime| runtime.source_info(target))?
    }

    fn start_session(
        &mut self,
        id: SessionId,
        key: &SessionKey,
        tuning: &SessionTuning,
    ) -> Result<WindowsSession, BackendError> {
        let link = self.link()?.clone();
        let (key, tuning) = (*key, *tuning);
        let started = link.call(move |runtime| runtime.start_session(id, &key, &tuning))??;
        Ok(WindowsSession {
            id,
            source_size: started.source_size,
            ended: started.ended,
            title: started.title,
            link,
        })
    }

    fn stop_session(&mut self, session: WindowsSession) {
        let id = session.id;
        let _ = session.link.call(move |runtime| runtime.stop_session(id));
    }

    fn create_surface(
        &mut self,
        overlay: OverlayId,
        spec: &SurfaceSpec,
    ) -> Result<WindowsSurface, BackendError> {
        let link = self.link()?.clone();
        let spec = *spec;
        let key = link.call(move |runtime| runtime.create_surface(overlay, &spec))??;
        Ok(WindowsSurface { key, link })
    }

    fn release_surface(&mut self, surface: WindowsSurface) {
        let key = surface.key;
        let _ = surface
            .link
            .call(move |runtime| runtime.release_surface(key));
    }

    fn connect(
        &mut self,
        session: &mut WindowsSession,
        surface: &mut WindowsSurface,
    ) -> Result<(), BackendError> {
        let (id, key) = (session.id, surface.key);
        self.link()?.call(move |runtime| runtime.connect(id, key))?
    }

    fn disconnect(&mut self, session: &mut WindowsSession, surface: &mut WindowsSurface) {
        let (id, key) = (session.id, surface.key);
        if let Ok(link) = self.link() {
            let _ = link.call(move |runtime| runtime.disconnect(id, key));
        }
    }
}

impl CaptureSession for WindowsSession {
    fn source_size(&self) -> Size {
        self.source_size
    }

    fn tune(&mut self, tuning: &SessionTuning) -> Result<(), BackendError> {
        let (id, tuning) = (self.id, *tuning);
        self.link.call(move |runtime| runtime.tune(id, &tuning))?
    }

    fn ended(&self) -> Option<SessionEndReason> {
        // Set by the overlay thread the moment it learns of it. No call.
        runtime::decode(self.ended.load(Ordering::Acquire))
    }

    fn source_title(&self) -> Option<SensitiveText> {
        // Kept up to date by the overlay thread. No call.
        self.title
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl OverlaySurface for WindowsSurface {
    fn apply(&mut self, spec: &SurfaceSpec) -> Result<(), BackendError> {
        let (key, spec) = (self.key, *spec);
        self.link.call(move |runtime| runtime.apply(key, &spec))?
    }
}
