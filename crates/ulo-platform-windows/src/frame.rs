//! What a capture source hands to the renderer.

use windows::Graphics::Capture::Direct3D11CaptureFrame;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;

use crate::error::Result;
use crate::time::QpcTime;

/// A size in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelSize {
    /// Width in physical pixels.
    pub width: u32,
    /// Height in physical pixels.
    pub height: u32,
}

impl PixelSize {
    /// A size from its two sides.
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    /// Whether either side is zero.
    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }
}

/// One frame, as a texture on the GPU.
///
/// The texture belongs to the source and is only valid while the frame is
/// alive. Dropping the frame gives the buffer back to the source.
#[derive(Debug)]
pub struct Frame {
    /// The frame's pixels, BGRA 8-bit.
    pub texture: ID3D11Texture2D,
    /// Size of the texture.
    pub texture_size: PixelSize,
    /// The part of the texture, from its top-left corner, that holds content.
    /// Smaller than the texture right after the source was resized.
    pub content_size: PixelSize,
    /// When the system composed (or the generator produced) the frame.
    pub timestamp: QpcTime,
    /// Keeps a captured frame's buffer checked out of the frame pool.
    pub(crate) lease: Option<Direct3D11CaptureFrame>,
}

impl Drop for Frame {
    fn drop(&mut self) {
        if let Some(lease) = self.lease.take() {
            // Returns the buffer now rather than when the last reference goes.
            let _ = lease.Close();
        }
    }
}

/// Something that produces frames on the GPU.
pub trait FrameSource {
    /// A handle that is signalled when [`FrameSource::next_frame`] should be
    /// called. Waiting on it is how the overlay thread sleeps between frames.
    fn wake_handle(&self) -> HANDLE;

    /// The newest frame, or `None` when nothing new has arrived. Call it once
    /// each time the wake handle is signalled. Older frames that were never
    /// fetched are dropped.
    fn next_frame(&mut self) -> Result<Option<Frame>>;
}
