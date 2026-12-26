//! One overlay: a window, its surface and the source it shows, plus the loop
//! that sleeps until the source has a frame.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE,
    PeekMessageW, QS_ALLINPUT, WM_QUIT,
};

use crate::error::{PlatformError, Result};
use crate::frame::{FrameSource, PixelSize};
use crate::gpu::GpuDevice;
use crate::surface::{OverlaySurface, SourceCrop};
use crate::time::QpcTime;
use crate::window::{OverlayWindow, WindowRect};

/// How an overlay is created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayConfig {
    /// Where the window is, in physical pixels.
    pub rect: WindowRect,
    /// The part of the source to show. `None` shows all of it.
    pub crop: Option<SourceCrop>,
    /// 0 hands a frame to the compositor at once and never blocks: the
    /// compositor shows the newest one at its next refresh, without tearing.
    /// 1 blocks the thread until a refresh, which stalls every other overlay
    /// on the thread and adds up to a frame of latency.
    pub sync_interval: u32,
    /// Keep the overlay out of screen captures, so an overlay of a monitor
    /// does not capture itself.
    pub exclude_from_capture: bool,
}

impl OverlayConfig {
    /// An overlay at `rect` that shows the whole source, presents without
    /// blocking and is hidden from captures.
    pub const fn new(rect: WindowRect) -> Self {
        Self {
            rect,
            crop: None,
            sync_interval: 0,
            exclude_from_capture: true,
        }
    }
}

/// What is known about a frame once it was handed to the compositor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PresentedFrame {
    /// When the source produced the frame.
    pub source_time: QpcTime,
    /// When presenting it returned.
    pub presented_at: QpcTime,
}

impl PresentedFrame {
    /// Time from the source producing the frame to it being presented.
    pub fn latency(&self) -> Duration {
        self.presented_at.saturating_since(self.source_time)
    }
}

/// A live overlay. It lives on the thread that created it.
#[derive(Debug)]
pub struct Overlay<'gpu, S: FrameSource> {
    gpu: &'gpu GpuDevice,
    // Declared before the window so the composition tree is released first.
    surface: OverlaySurface,
    window: OverlayWindow,
    source: S,
    crop: Option<SourceCrop>,
    sync_interval: u32,
}

impl<'gpu, S: FrameSource> Overlay<'gpu, S> {
    /// Creates the overlay and shows its window. The window stays empty until
    /// the first frame is rendered.
    pub fn new(gpu: &'gpu GpuDevice, source: S, config: OverlayConfig) -> Result<Self> {
        let window = OverlayWindow::new(config.rect)?;
        if config.exclude_from_capture {
            // Not available before Windows 10 2004. The overlay still works.
            let _ = window.set_excluded_from_capture(true);
        }
        let surface = OverlaySurface::new(gpu, window.hwnd(), window.client_size()?)?;
        window.show();
        Ok(Self {
            gpu,
            surface,
            window,
            source,
            crop: config.crop,
            sync_interval: config.sync_interval,
        })
    }

    /// The overlay's window.
    pub fn window(&self) -> &OverlayWindow {
        &self.window
    }

    /// The overlay's surface.
    pub fn surface(&self) -> &OverlaySurface {
        &self.surface
    }

    /// The overlay's source.
    pub fn source(&self) -> &S {
        &self.source
    }

    /// Changes the part of the source that is shown, from the next frame on.
    pub fn set_crop(&mut self, crop: Option<SourceCrop>) {
        self.crop = crop;
    }

    /// Draws the source's newest frame into the back buffer without showing
    /// it. Returns the time the source produced it, or `None` when the source
    /// had nothing new.
    pub fn draw_next(&mut self) -> Result<Option<QpcTime>> {
        let Some(frame) = self.source.next_frame()? else {
            return Ok(None);
        };
        let size: PixelSize = self.window.client_size()?;
        self.surface.resize(self.gpu, size)?;
        self.surface.draw(self.gpu, &frame, self.crop)?;
        Ok(Some(frame.timestamp))
    }

    /// Draws and presents the source's newest frame. Returns `None` when the
    /// source had nothing new, in which case nothing is presented.
    pub fn render_next(&mut self) -> Result<Option<PresentedFrame>> {
        let Some(source_time) = self.draw_next()? else {
            return Ok(None);
        };
        self.surface.present(self.gpu, self.sync_interval)?;
        Ok(Some(PresentedFrame {
            source_time,
            presented_at: QpcTime::now(),
        }))
    }

    /// Runs the overlay for `duration`, or until the thread receives a quit
    /// message. `on_frame` is called for every presented frame.
    ///
    /// The thread sleeps in one wait that ends when the source has a frame or
    /// a window message arrives. Nothing polls, so an overlay whose source is
    /// not changing uses no CPU.
    pub fn run_for(
        &mut self,
        duration: Duration,
        mut on_frame: impl FnMut(&PresentedFrame),
    ) -> Result<()> {
        let deadline = Instant::now() + duration;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Ok(());
            }
            // Rounded up, so the last fraction of a millisecond does not spin.
            let timeout =
                u32::try_from(remaining.as_micros().div_ceil(1000)).unwrap_or(u32::MAX - 1);
            let handles = [self.source.wake_handle()];
            // SAFETY: the handle is owned by the source, which outlives the call.
            let woken = unsafe {
                MsgWaitForMultipleObjectsEx(
                    Some(&handles),
                    timeout,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                )
            };
            if woken == WAIT_OBJECT_0 {
                if let Some(presented) = self.render_next()? {
                    on_frame(&presented);
                }
            } else if woken.0 == WAIT_OBJECT_0.0 + 1 {
                if !pump_messages() {
                    return Ok(());
                }
            } else if woken == WAIT_TIMEOUT {
                return Ok(());
            } else if woken == WAIT_FAILED {
                return Err(PlatformError::Os {
                    context: "wait for a frame",
                    source: windows::core::Error::from_thread(),
                });
            }
        }
    }
}

/// Dispatches every queued message of the calling thread. Returns `false`
/// when a quit message was among them.
pub fn pump_messages() -> bool {
    let mut message = MSG::default();
    // SAFETY: `message` is valid for the calls.
    unsafe {
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            if message.message == WM_QUIT {
                return false;
            }
            DispatchMessageW(&message);
        }
    }
    true
}
