//! A captured frame: a reference to GPU-shareable memory, never a copy of pixels.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::Arc;

use objc2_core_foundation::{CFDictionary, CFNumber, CFRetained, CFString};
use objc2_io_surface::{
    IOSurfaceLockOptions, IOSurfaceRef, kIOSurfaceBytesPerElement, kIOSurfaceHeight,
    kIOSurfacePixelFormat, kIOSurfaceWidth,
};
use objc2_quartz_core::CACurrentMediaTime;
use ulo_core::Size;

use crate::MacError;

/// `'BGRA'`, the pixel format of every surface in the pipeline.
pub(crate) const PIXEL_FORMAT_BGRA: u32 = u32::from_be_bytes(*b"BGRA");
pub(crate) const BYTES_PER_PIXEL: usize = 4;

/// Seconds on the host clock (`mach_absolute_time`). Capture timestamps, GPU
/// completion times and presentation times all use this clock, so they can be
/// subtracted from each other.
pub fn host_time_now() -> f64 {
    CACurrentMediaTime()
}

/// An IOSurface: pixel memory the window server, ScreenCaptureKit and Metal
/// can all use without copying.
#[derive(Debug, Clone)]
pub struct Surface(CFRetained<IOSurfaceRef>);

// SAFETY: IOSurface objects are reference counted atomically and the
// IOSurface functions used here may be called from any thread. Access to the
// pixel memory itself goes through the surface's own lock.
unsafe impl Send for Surface {}
// SAFETY: see above.
unsafe impl Sync for Surface {}

impl Surface {
    pub(crate) fn from_retained(surface: CFRetained<IOSurfaceRef>) -> Self {
        Self(surface)
    }

    /// Allocates a BGRA surface with undefined contents.
    pub fn new_bgra(size: Size) -> Result<Self, MacError> {
        let failed = MacError::SurfaceAllocation {
            width: size.width,
            height: size.height,
        };
        let (Ok(width), Ok(height)) = (i32::try_from(size.width), i32::try_from(size.height))
        else {
            return Err(failed);
        };
        if size.is_empty() {
            return Err(MacError::EmptySize);
        }
        let number = |value: i32| CFNumber::new_i32(value);
        let values = [
            number(width),
            number(height),
            number(BYTES_PER_PIXEL as i32),
            number(PIXEL_FORMAT_BGRA as i32),
        ];
        // SAFETY: these are immutable CFString constants exported by IOSurface.
        let keys: [&CFString; 4] = unsafe {
            [
                kIOSurfaceWidth,
                kIOSurfaceHeight,
                kIOSurfaceBytesPerElement,
                kIOSurfacePixelFormat,
            ]
        };
        let values: Vec<&CFNumber> = values.iter().map(|v| &**v).collect();
        let properties = CFDictionary::<CFString, CFNumber>::from_slices(&keys, &values);
        // SAFETY: the dictionary holds only the documented keys with CFNumber
        // values, which is what IOSurfaceCreate expects.
        let properties: &CFDictionary<CFString, CFNumber> = &properties;
        let untyped: &CFDictionary = properties.as_ref();
        let surface = unsafe { IOSurfaceRef::new(untyped) }.ok_or(failed)?;
        Ok(Self(surface))
    }

    pub(crate) fn as_ref(&self) -> &IOSurfaceRef {
        &self.0
    }

    pub fn size(&self) -> Size {
        Size::new(self.0.width() as u32, self.0.height() as u32)
    }

    /// Whether a frame, or another process such as the window server, is
    /// currently using the surface.
    pub fn is_in_use(&self) -> bool {
        self.0.is_in_use()
    }

    /// Identifier that is unique among live surfaces on this machine.
    pub(crate) fn id(&self) -> u32 {
        self.0.id()
    }

    /// Copies tightly packed BGRA rows into the surface. Only the synthetic
    /// source and tests write pixels on the CPU; captured frames never do.
    pub fn write_bgra(&self, pixels: &[u8]) -> Result<(), MacError> {
        let size = self.size();
        let row_bytes = size.width as usize * BYTES_PER_PIXEL;
        if pixels.len() != row_bytes * size.height as usize {
            return Err(MacError::EmptySize);
        }
        self.with_locked_memory(IOSurfaceLockOptions::empty(), |base, stride| {
            for (row, source) in pixels.chunks_exact(row_bytes).enumerate() {
                // SAFETY: the surface is locked, `base` points to at least
                // `stride * height` bytes, `stride >= row_bytes`, and the
                // source row is exactly `row_bytes` long.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        source.as_ptr(),
                        base.as_ptr().cast::<u8>().add(row * stride),
                        row_bytes,
                    );
                }
            }
        })
    }

    /// Reads the surface back as tightly packed BGRA rows. For tests.
    pub fn read_bgra(&self) -> Result<Vec<u8>, MacError> {
        let size = self.size();
        let row_bytes = size.width as usize * BYTES_PER_PIXEL;
        let mut pixels = vec![0u8; row_bytes * size.height as usize];
        self.with_locked_memory(IOSurfaceLockOptions::ReadOnly, |base, stride| {
            for (row, target) in pixels.chunks_exact_mut(row_bytes).enumerate() {
                // SAFETY: as in `write_bgra`, with source and target swapped.
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        base.as_ptr().cast::<u8>().add(row * stride),
                        target.as_mut_ptr(),
                        row_bytes,
                    );
                }
            }
        })?;
        Ok(pixels)
    }

    fn with_locked_memory(
        &self,
        options: IOSurfaceLockOptions,
        work: impl FnOnce(NonNull<c_void>, usize),
    ) -> Result<(), MacError> {
        // SAFETY: a null seed pointer is allowed.
        if unsafe { self.0.lock(options, std::ptr::null_mut()) } != 0 {
            return Err(MacError::Metal("could not lock a surface".to_owned()));
        }
        work(self.0.base_address(), self.0.bytes_per_row());
        // SAFETY: the surface was locked above with the same options.
        unsafe { self.0.unlock(options, std::ptr::null_mut()) };
        Ok(())
    }
}

/// One frame from a capture source. Cloning is cheap and shares the surface.
///
/// While any clone is alive the surface is marked "in use", which tells the
/// producer (ScreenCaptureKit recycles its surfaces) not to draw into it.
#[derive(Debug, Clone)]
pub struct Frame(Arc<FrameInner>);

#[derive(Debug)]
struct FrameInner {
    surface: Surface,
    size: Size,
    host_time: f64,
    sequence: u64,
}

impl Frame {
    /// `host_time` is when the content was captured, on the [`host_time_now`] clock.
    pub fn new(surface: Surface, host_time: f64, sequence: u64) -> Self {
        surface.0.increment_use_count();
        let size = surface.size();
        Self(Arc::new(FrameInner {
            surface,
            size,
            host_time,
            sequence,
        }))
    }

    pub fn surface(&self) -> &Surface {
        &self.0.surface
    }

    /// Size in pixels.
    pub fn size(&self) -> Size {
        self.0.size
    }

    pub fn host_time(&self) -> f64 {
        self.0.host_time
    }

    /// Position in the source's stream, starting at 0.
    pub fn sequence(&self) -> u64 {
        self.0.sequence
    }
}

impl Drop for FrameInner {
    fn drop(&mut self) {
        self.surface.0.decrement_use_count();
    }
}
