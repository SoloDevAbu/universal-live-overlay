//! A source of generated frames, for tests and benchmarks on machines where
//! real capture is not possible. Frames are produced on the GPU and take the
//! same path through the renderer as captured ones.

use std::time::Duration;

use windows::Win32::Foundation::{HANDLE, RECT};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, ID3D11RenderTargetView, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

use crate::error::{Context, PlatformError, Result};
use crate::event::WakeTimer;
use crate::frame::{Frame, FrameSource, PixelSize};
use crate::gpu::{GpuDevice, created};
use crate::time::QpcTime;

/// What the generated frames show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntheticPattern {
    /// Four quadrants in fixed colours ([`SyntheticPattern::QUADRANT_COLORS`]).
    /// Every frame is identical, which makes pixels predictable.
    Quadrants,
    /// The quadrants with a white bar that moves a little every frame, so
    /// consecutive frames differ like live content.
    MovingBar,
}

impl SyntheticPattern {
    /// Colours of the quadrants as `[red, green, blue]`, in the order
    /// top-left, top-right, bottom-left, bottom-right.
    pub const QUADRANT_COLORS: [[u8; 3]; 4] =
        [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0]];
}

/// Generates frames at a fixed rate.
#[derive(Debug)]
pub struct SyntheticSource {
    context: windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext1,
    texture: ID3D11Texture2D,
    target: ID3D11RenderTargetView,
    size: PixelSize,
    pattern: SyntheticPattern,
    interval: Duration,
    timer: WakeTimer,
    next_due: QpcTime,
    frame_index: u64,
}

impl SyntheticSource {
    /// Creates a source of `size` pixels that produces `frames_per_second`
    /// frames. The first frame is due immediately.
    pub fn new(
        gpu: &GpuDevice,
        size: PixelSize,
        frames_per_second: u32,
        pattern: SyntheticPattern,
    ) -> Result<Self> {
        if size.is_empty() {
            return Err(PlatformError::InvalidArgument(
                "source size must not be zero",
            ));
        }
        if frames_per_second == 0 {
            return Err(PlatformError::InvalidArgument(
                "frame rate must not be zero",
            ));
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.width,
            Height: size.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            ..Default::default()
        };
        let mut texture = None;
        let mut target = None;
        // SAFETY: `desc` outlives the calls and the out pointers refer to local `Option`s.
        let (texture, target) = unsafe {
            gpu.device()
                .CreateTexture2D(&desc, None, Some(&mut texture))
                .context("create synthetic texture")?;
            let texture = created(texture, "create synthetic texture")?;
            gpu.device()
                .CreateRenderTargetView(&texture, None, Some(&mut target))
                .context("create synthetic target")?;
            (texture, created(target, "create synthetic target")?)
        };

        let timer = WakeTimer::new()?;
        timer.arm(Duration::ZERO)?;
        let source = Self {
            context: gpu.context1().clone(),
            texture,
            target,
            size,
            pattern,
            interval: Duration::from_secs(1) / frames_per_second,
            timer,
            next_due: QpcTime::now(),
            frame_index: 0,
        };
        let whole = RECT {
            left: 0,
            top: 0,
            right: size.width as i32,
            bottom: size.height as i32,
        };
        source.paint_quadrants(&whole);
        Ok(source)
    }

    /// Frames generated so far.
    pub fn frames_generated(&self) -> u64 {
        self.frame_index
    }

    /// The four quadrants, clipped to `area`.
    fn paint_quadrants(&self, area: &RECT) {
        let half_width = (self.size.width / 2) as i32;
        let half_height = (self.size.height / 2) as i32;
        let width = self.size.width as i32;
        let height = self.size.height as i32;
        let quadrants = [
            RECT {
                left: 0,
                top: 0,
                right: half_width,
                bottom: half_height,
            },
            RECT {
                left: half_width,
                top: 0,
                right: width,
                bottom: half_height,
            },
            RECT {
                left: 0,
                top: half_height,
                right: half_width,
                bottom: height,
            },
            RECT {
                left: half_width,
                top: half_height,
                right: width,
                bottom: height,
            },
        ];
        for (quadrant, [red, green, blue]) in
            quadrants.iter().zip(SyntheticPattern::QUADRANT_COLORS)
        {
            let clipped = RECT {
                left: quadrant.left.max(area.left),
                top: quadrant.top.max(area.top),
                right: quadrant.right.min(area.right),
                bottom: quadrant.bottom.min(area.bottom),
            };
            if clipped.left < clipped.right && clipped.top < clipped.bottom {
                let color = [
                    f32::from(red) / 255.0,
                    f32::from(green) / 255.0,
                    f32::from(blue) / 255.0,
                    1.0,
                ];
                self.clear(&clipped, color);
            }
        }
    }

    fn bar_rect(&self, frame_index: u64) -> RECT {
        let width = self.size.width as i32;
        let bar_width = (width / 16).max(1);
        let travel = u64::from((width - bar_width).max(1).unsigned_abs());
        let left = ((frame_index * 4) % travel) as i32;
        RECT {
            left,
            top: 0,
            right: left + bar_width,
            bottom: self.size.height as i32,
        }
    }

    /// Paints only what differs from the previous frame, so that generating
    /// a frame costs next to nothing and a benchmark measures the renderer.
    fn paint(&self) {
        if self.pattern != SyntheticPattern::MovingBar {
            return;
        }
        if self.frame_index > 0 {
            self.paint_quadrants(&self.bar_rect(self.frame_index - 1));
        }
        self.clear(&self.bar_rect(self.frame_index), [1.0; 4]);
    }

    fn clear(&self, rect: &RECT, color: [f32; 4]) {
        // SAFETY: the colour and rectangle outlive the call. Filling
        // rectangles this way needs no shader and no CPU-side pixels.
        unsafe {
            self.context
                .ClearView(&self.target, &color, Some(std::slice::from_ref(rect)))
        };
    }
}

impl FrameSource for SyntheticSource {
    fn wake_handle(&self) -> HANDLE {
        self.timer.raw()
    }

    /// Generates one frame and arms the timer for the next one. Unlike a
    /// capture, every call produces a frame.
    fn next_frame(&mut self) -> Result<Option<Frame>> {
        self.paint();
        self.frame_index += 1;

        let now = QpcTime::now();
        // Scheduling from the previous due time keeps the average rate exact:
        // a frame that was a little late is followed by a shorter wait. Only
        // after a real stall does the schedule restart, instead of bursting.
        self.next_due = self.next_due.saturating_add(self.interval);
        if self.next_due.saturating_add(self.interval * 2) < now {
            self.next_due = now;
        }
        self.timer.arm(self.next_due.saturating_since(now))?;

        Ok(Some(Frame {
            texture: self.texture.clone(),
            texture_size: self.size,
            content_size: self.size,
            timestamp: now,
            lease: None,
        }))
    }
}
