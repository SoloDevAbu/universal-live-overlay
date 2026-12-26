//! Helpers shared by the integration tests.
#![allow(dead_code)]

use std::time::{Duration, Instant};

use ulo_platform_windows::overlay::pump_messages;
use ulo_platform_windows::{Frame, FrameSource, PlatformError};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, InvalidateRect, UpdateWindow};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, MWMO_INPUTAVAILABLE,
    MsgWaitForMultipleObjectsEx, QS_ALLINPUT, RegisterClassExW, SW_SHOWNOACTIVATE, ShowWindow,
    WNDCLASSEXW, WS_OVERLAPPEDWINDOW,
};
use windows::core::w;

/// The colour the test source window is filled with, as `[red, green, blue]`.
pub const SOURCE_COLOR: [u8; 3] = [30, 144, 200];

/// An ordinary window filled with [`SOURCE_COLOR`], to be captured.
pub struct SourceWindow {
    pub hwnd: HWND,
}

impl SourceWindow {
    pub fn show() -> Self {
        let [red, green, blue] = SOURCE_COLOR;
        let color = COLORREF(u32::from(red) | (u32::from(green) << 8) | (u32::from(blue) << 16));
        // SAFETY: the class structure and strings outlive the calls. Registering
        // the class a second time fails harmlessly.
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None).expect("module handle");
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(source_window_proc),
                hInstance: instance.into(),
                hbrBackground: CreateSolidBrush(color),
                lpszClassName: w!("UniversalLiveOverlay.TestSource"),
                ..Default::default()
            };
            RegisterClassExW(&class);
            CreateWindowExW(
                Default::default(),
                w!("UniversalLiveOverlay.TestSource"),
                w!("Test source"),
                WS_OVERLAPPEDWINDOW,
                80,
                80,
                480,
                360,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .expect("create source window")
        };
        let window = Self { hwnd };
        // SAFETY: the window is live and owned by this thread.
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = UpdateWindow(hwnd);
        }
        pump_messages();
        window
    }

    /// Makes the window paint again, which gives the capture a new frame.
    pub fn repaint(&self) {
        // SAFETY: the window is live and owned by this thread.
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, true);
            let _ = UpdateWindow(self.hwnd);
        }
    }

    pub fn close(self) {
        drop(self);
        pump_messages();
    }
}

impl Drop for SourceWindow {
    fn drop(&mut self) {
        // SAFETY: the window is owned by this value.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

extern "system" fn source_window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: forwarding the unchanged arguments of this message.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

/// Waits until `source` signals, pumping window messages meanwhile. Returns
/// `false` when `timeout` passed first.
pub fn wait_for_wake(source: &impl FrameSource, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        let handles = [source.wake_handle()];
        // SAFETY: the handle is owned by the source, which outlives the call.
        let woken = unsafe {
            MsgWaitForMultipleObjectsEx(
                Some(&handles),
                remaining.as_millis().clamp(1, 50) as u32,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            )
        };
        if woken.0 == 0 {
            return true;
        }
        pump_messages();
    }
}

/// The next frame of `source`, waiting up to `timeout` for it. `tick` runs
/// between waits, for example to make the captured window change.
pub fn next_frame_within(
    source: &mut impl FrameSource,
    timeout: Duration,
    mut tick: impl FnMut(),
) -> Result<Option<Frame>, PlatformError> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        tick();
        if wait_for_wake(source, Duration::from_millis(100))
            && let Some(frame) = source.next_frame()?
        {
            return Ok(Some(frame));
        }
    }
    Ok(None)
}

/// Whether two colours differ by at most `tolerance` in every channel.
pub fn close_to(actual: [u8; 4], expected: [u8; 3], tolerance: u8) -> bool {
    actual[..3]
        .iter()
        .zip(expected)
        .all(|(a, e)| a.abs_diff(e) <= tolerance)
}
