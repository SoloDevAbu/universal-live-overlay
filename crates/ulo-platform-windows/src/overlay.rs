//! One overlay: a window, its surface and the source it shows, plus the loop
//! that sleeps until the source has a frame.

use std::time::{Duration, Instant};

use windows::Win32::Foundation::{WAIT_FAILED, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE,
    PeekMessageW, QS_ALLINPUT, WM_QUIT,
};

use crate::error::{PlatformError, Result};
use crate::frame::{Frame, FrameSource, PixelSize};
use crate::gpu::GpuDevice;
use crate::surface::{DrawLook, OverlaySurface, SourceCrop};
use crate::time::QpcTime;
use crate::window::{OverlayWindow, WindowRect};

/// How an overlay is created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OverlayConfig {
    /// Where the window is, in physical pixels.
    pub rect: WindowRect,
    /// The part of the source to show. `None` shows all of it.
    pub crop: Option<SourceCrop>,
    /// Keep the overlay out of screen captures, so an overlay of a monitor
    /// does not capture itself.
    pub exclude_from_capture: bool,
}

impl OverlayConfig {
    /// An overlay at `rect` that shows the whole source and is hidden from captures.
    pub const fn new(rect: WindowRect) -> Self {
        Self {
            rect,
            crop: None,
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
    // A frame that was fetched while the swap chain was busy. Declared before
    // the source so its buffer is returned before the source is closed.
    pending: Option<Frame>,
    source: S,
    crop: Option<SourceCrop>,
    look: DrawLook,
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
            pending: None,
            source,
            crop: config.crop,
            look: DrawLook::stretched(),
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

    /// Changes how frames are laid out and dressed, from the next frame on.
    /// A new overlay stretches the bare picture over its window.
    pub fn set_look(&mut self, look: DrawLook) {
        self.look = look;
    }

    /// Draws the source's newest frame into the back buffer without showing
    /// it. Returns the time the source produced it, or `None` when the source
    /// had nothing new.
    pub fn draw_next(&mut self) -> Result<Option<QpcTime>> {
        match self.next_frame_with_content()? {
            Some(frame) => self.draw(&frame),
            None => Ok(None),
        }
    }

    /// Draws and presents the source's newest frame, waiting for the swap
    /// chain if it is still busy with the previous one. Returns `None` when
    /// the source had nothing new, in which case nothing is presented.
    pub fn render_next(&mut self) -> Result<Option<PresentedFrame>> {
        let Some(frame) = self.next_frame_with_content()? else {
            return Ok(None);
        };
        // Presenting works without the wait too, it then blocks instead.
        self.surface.wait_until_ready(PRESENT_WAIT);
        self.present_frame(&frame)
    }

    /// The source's newest frame, unless it has no content. Such a frame is
    /// dropped here, before anything waits for the swap chain on its behalf:
    /// a wait that is not followed by a present would never be signalled again.
    fn next_frame_with_content(&mut self) -> Result<Option<Frame>> {
        Ok(self
            .source
            .next_frame()?
            .filter(|frame| !frame.content_size.is_empty()))
    }

    /// Draws `frame` at the window's current size. `None` when the frame
    /// had no content, in which case nothing was drawn.
    fn draw(&mut self, frame: &Frame) -> Result<Option<QpcTime>> {
        let size: PixelSize = self.window.client_size()?;
        self.surface.resize(self.gpu, size)?;
        let drawn = self.surface.draw(self.gpu, frame, self.crop, &self.look)?;
        Ok(drawn.then_some(frame.timestamp))
    }

    fn present_frame(&mut self, frame: &Frame) -> Result<Option<PresentedFrame>> {
        let Some(source_time) = self.draw(frame)? else {
            return Ok(None);
        };
        self.surface.present()?;
        Ok(Some(PresentedFrame {
            source_time,
            presented_at: QpcTime::now(),
        }))
    }

    /// Makes the picture fill the window after the window changed size. The
    /// picture on screen is stretched until the source delivers a frame that
    /// is drawn at the new size.
    pub fn follow_window_size(&mut self) -> Result<()> {
        let size = self.window.client_size()?;
        self.surface.stretch_to(size)
    }

    /// Runs the overlay for `duration`, or until the thread receives a quit
    /// message. `on_frame` is called for every presented frame.
    ///
    /// The thread sleeps in one wait that ends when the source has a frame,
    /// the swap chain can take one, or a window message arrives. Nothing
    /// polls, so an overlay whose source is not changing uses no CPU.
    ///
    /// A frame is drawn only when the swap chain is ready for it. While it is
    /// busy the newest frame is kept and older ones are dropped, so the
    /// overlay shows the latest content and never falls behind the source.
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
            // The swap chain is ready most of the time, so it is only waited
            // for while a frame is held back. Otherwise the wait would spin.
            let handles = [self.source.wake_handle(), self.surface.ready_handle()];
            let waited = if self.pending.is_some() {
                &handles[..]
            } else {
                &handles[..1]
            };
            // SAFETY: the handles are owned by the source and the surface,
            // which outlive the call.
            let woken = unsafe {
                MsgWaitForMultipleObjectsEx(Some(waited), timeout, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
            };
            let index = woken.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
            if woken == WAIT_TIMEOUT {
                return Ok(());
            } else if woken == WAIT_FAILED {
                return Err(PlatformError::Os {
                    context: "wait for a frame",
                    source: windows::core::Error::from_thread(),
                });
            } else if index == 0 {
                // A newer frame replaces one that is still held back.
                if let Some(frame) = self.next_frame_with_content()? {
                    self.pending = Some(frame);
                }
            } else if index < waited.len() {
                if let Some(frame) = self.pending.take()
                    && let Some(presented) = self.present_frame(&frame)?
                {
                    on_frame(&presented);
                }
            } else {
                if !pump_messages() {
                    return Ok(());
                }
                // A message may have resized the window.
                self.follow_window_size()?;
            }
        }
    }
}

/// How long the simple render path waits for a busy swap chain before it
/// presents anyway. Far longer than any screen refresh.
const PRESENT_WAIT: Duration = Duration::from_millis(500);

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
