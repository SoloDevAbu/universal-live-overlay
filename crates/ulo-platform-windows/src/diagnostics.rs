//! Tools for tests and benchmarks only: reading pixels back from the GPU,
//! which the live frame path never does, and an ordinary window with moving
//! content to capture.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WAIT_OBJECT_0, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, GetDC, HBRUSH, ReleaseDC,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, MWMO_INPUTAVAILABLE,
    MsgWaitForMultipleObjectsEx, QS_ALLINPUT, RegisterClassExW, SW_SHOWNOACTIVATE, ShowWindow,
    WNDCLASSEXW, WS_OVERLAPPEDWINDOW,
};
use windows::core::w;

use crate::event::WakeTimer;
use crate::overlay::pump_messages;
use crate::time::QpcTime;
use crate::window::WindowRect;

use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_STAGING, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};

use crate::error::{Context, PlatformError, Result};
use crate::frame::PixelSize;
use crate::gpu::{GpuDevice, created};

/// Pixels copied out of a texture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    size: PixelSize,
    /// Rows from top to bottom, four bytes per pixel: blue, green, red, alpha.
    bgra: Vec<u8>,
}

impl Image {
    /// Size of the image.
    pub fn size(&self) -> PixelSize {
        self.size
    }

    /// The pixel at `x`, `y` as `[red, green, blue, alpha]`. `None` outside the image.
    pub fn rgba(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.size.width || y >= self.size.height {
            return None;
        }
        let offset = (y as usize * self.size.width as usize + x as usize) * 4;
        let pixel = self.bgra.get(offset..offset + 4)?;
        Some([pixel[2], pixel[1], pixel[0], pixel[3]])
    }
}

/// Copies a BGRA texture to system memory.
pub fn read_texture(gpu: &GpuDevice, texture: &ID3D11Texture2D) -> Result<Image> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: `desc` is valid for the call.
    unsafe { texture.GetDesc(&mut desc) };
    if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM {
        return Err(PlatformError::InvalidArgument(
            "only BGRA textures can be read back",
        ));
    }
    let size = PixelSize::new(desc.Width, desc.Height);
    let staging_desc = D3D11_TEXTURE2D_DESC {
        Width: desc.Width,
        Height: desc.Height,
        MipLevels: 1,
        ArraySize: 1,
        Format: desc.Format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_STAGING,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        ..Default::default()
    };
    let mut staging = None;
    // SAFETY: the descriptor outlives the call and the out pointer refers to a local.
    unsafe {
        gpu.device()
            .CreateTexture2D(&staging_desc, None, Some(&mut staging))
    }
    .context("create staging texture")?;
    let staging = created(staging, "create staging texture")?;

    let context = gpu.context();
    let row_bytes = size.width as usize * 4;
    let mut bgra = Vec::with_capacity(row_bytes * size.height as usize);
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    // SAFETY: both textures belong to this device and have the same size and
    // format. While mapped, `pData` points at `RowPitch * Height` readable
    // bytes, and `RowPitch` is at least one row of pixels.
    unsafe {
        context.CopyResource(&staging, texture);
        context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .context("map staging texture")?;
        for row in 0..size.height as usize {
            let start = mapped
                .pData
                .cast::<u8>()
                .add(row * mapped.RowPitch as usize);
            bgra.extend_from_slice(std::slice::from_raw_parts(start, row_bytes));
        }
        context.Unmap(&staging, 0);
    }
    Ok(Image { size, bgra })
}

/// An ordinary application window whose content changes at a fixed rate: a
/// light bar that moves across a dark background. It gives a benchmark
/// something real to capture, since a capture only delivers frames when its
/// source changes.
#[derive(Debug)]
pub struct AnimatedWindow {
    hwnd: HWND,
    background: HBRUSH,
    bar: HBRUSH,
    step: i32,
}

impl AnimatedWindow {
    /// Creates and shows the window. It belongs to the calling thread.
    pub fn show(rect: WindowRect) -> Result<Self> {
        // SAFETY: the class structure and the strings outlive the calls.
        // Registering the class a second time fails harmlessly.
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None).context("get module handle")?;
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(animated_window_proc),
                hInstance: instance.into(),
                lpszClassName: w!("UniversalLiveOverlay.AnimatedWindow"),
                ..Default::default()
            };
            RegisterClassExW(&class);
            CreateWindowExW(
                Default::default(),
                w!("UniversalLiveOverlay.AnimatedWindow"),
                w!("Benchmark source"),
                WS_OVERLAPPEDWINDOW,
                rect.x,
                rect.y,
                i32::try_from(rect.width).unwrap_or(i32::MAX),
                i32::try_from(rect.height).unwrap_or(i32::MAX),
                None,
                None,
                Some(instance.into()),
                None,
            )
            .context("create animated window")?
        };
        // SAFETY: no pointers are passed; the window is live.
        let window = unsafe {
            let window = Self {
                hwnd,
                background: CreateSolidBrush(COLORREF(0x0040_2010)),
                bar: CreateSolidBrush(COLORREF(0x00F0_F0F0)),
                step: 0,
            };
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            window
        };
        pump_messages();
        Ok(window)
    }

    /// The window handle as a plain number, to hand to another thread.
    pub fn raw_handle(&self) -> isize {
        self.hwnd.0 as isize
    }

    /// Repaints the window `frames_per_second` times a second until `stop`
    /// is set. Checks `stop` at least every 100 ms.
    pub fn animate_until(&mut self, stop: &AtomicBool, frames_per_second: u32) -> Result<()> {
        if frames_per_second == 0 {
            return Err(PlatformError::InvalidArgument(
                "frame rate must not be zero",
            ));
        }
        let interval = Duration::from_secs(1) / frames_per_second;
        let timer = WakeTimer::new()?;
        let mut next_due = QpcTime::now();
        timer.arm(Duration::ZERO)?;
        while !stop.load(Ordering::Acquire) {
            let handles = [timer.raw()];
            // SAFETY: the timer outlives the call.
            let woken = unsafe {
                MsgWaitForMultipleObjectsEx(Some(&handles), 100, QS_ALLINPUT, MWMO_INPUTAVAILABLE)
            };
            if woken == WAIT_OBJECT_0 {
                self.paint();
                let now = QpcTime::now();
                next_due = next_due.saturating_add(interval);
                if next_due.saturating_add(interval * 2) < now {
                    next_due = now;
                }
                timer.arm(next_due.saturating_since(now))?;
            } else {
                pump_messages();
            }
        }
        Ok(())
    }

    fn paint(&mut self) {
        let mut client = RECT::default();
        // SAFETY: the window is live and owned by this thread; the device
        // context is released before returning; the rectangles outlive the calls.
        unsafe {
            if GetClientRect(self.hwnd, &mut client).is_err() {
                return;
            }
            let bar_width = (client.right / 16).max(1);
            let travel = (client.right - bar_width).max(1);
            let left = (self.step * 4) % travel;
            let bar = RECT {
                left,
                top: 0,
                right: left + bar_width,
                bottom: client.bottom,
            };
            let context = GetDC(Some(self.hwnd));
            FillRect(context, &client, self.background);
            FillRect(context, &bar, self.bar);
            ReleaseDC(Some(self.hwnd), context);
        }
        self.step = self.step.wrapping_add(1).max(0);
    }
}

impl Drop for AnimatedWindow {
    fn drop(&mut self) {
        // SAFETY: the window and the brushes are owned by this value.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            let _ = DeleteObject(self.background.into());
            let _ = DeleteObject(self.bar.into());
        }
    }
}

extern "system" fn animated_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: forwarding the unchanged arguments of this message.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}
