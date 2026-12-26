//! The native window an overlay is shown in.

use std::sync::OnceLock;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow,
    SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, HTCAPTION, HWND_TOPMOST,
    RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOZORDER,
    SetWindowDisplayAffinity, SetWindowPos, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
    WM_DPICHANGED, WM_ERASEBKGND, WM_NCHITTEST, WNDCLASSEXW, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::error::{Context, PlatformError, Result};
use crate::frame::PixelSize;

const CLASS_NAME: PCWSTR = w!("UniversalLiveOverlay.Overlay");

/// Position and size of a window in physical pixels of the virtual screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowRect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width.
    pub width: u32,
    /// Height.
    pub height: u32,
}

/// A borderless, always-on-top window without a taskbar button that does not
/// take focus when shown.
///
/// It has no redirection bitmap: nothing is ever drawn into the window itself,
/// DirectComposition shows a swap chain in it. That is what later allows
/// per-pixel transparency, opacity and rounded corners without extra copies.
///
/// The window belongs to the thread that created it, and that thread must run
/// a message loop. All coordinates are physical pixels: the creating thread is
/// switched to per-monitor DPI awareness, so the system never scales the
/// window, whatever the manifest of the executable says.
#[derive(Debug)]
pub struct OverlayWindow {
    hwnd: HWND,
}

impl OverlayWindow {
    /// Creates the window, hidden.
    pub fn new(rect: WindowRect) -> Result<Self> {
        if rect.width == 0 || rect.height == 0 {
            return Err(PlatformError::InvalidArgument(
                "window size must not be zero",
            ));
        }
        let _dpi = ThreadDpiAwareness::per_monitor();
        register_class()?;
        // SAFETY: the class is registered, the strings are static and no
        // creation parameter is passed.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CLASS_NAME,
                PCWSTR::null(),
                WS_POPUP,
                rect.x,
                rect.y,
                i32::try_from(rect.width).unwrap_or(i32::MAX),
                i32::try_from(rect.height).unwrap_or(i32::MAX),
                None,
                None,
                Some(module_instance()?.into()),
                None,
            )
        }
        .context("create overlay window")?;
        Ok(Self { hwnd })
    }

    /// The window handle.
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// The window handle as a plain number, to hand to another thread.
    pub fn raw_handle(&self) -> isize {
        self.hwnd.0 as isize
    }

    /// Shows the window without giving it focus.
    pub fn show(&self) {
        // SAFETY: the window is live and owned by this thread.
        let _ = unsafe { ShowWindow(self.hwnd, SW_SHOWNOACTIVATE) };
    }

    /// Hides the window.
    pub fn hide(&self) {
        // SAFETY: as above.
        let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
    }

    /// Moves and resizes the window. It stays on top and does not take focus.
    pub fn set_rect(&self, rect: WindowRect) -> Result<()> {
        // SAFETY: the window is live and owned by this thread.
        unsafe {
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                rect.x,
                rect.y,
                i32::try_from(rect.width).unwrap_or(i32::MAX),
                i32::try_from(rect.height).unwrap_or(i32::MAX),
                SWP_NOACTIVATE,
            )
        }
        .context("move overlay window")
    }

    /// Size of the drawable area in physical pixels.
    pub fn client_size(&self) -> Result<PixelSize> {
        let mut rect = RECT::default();
        // SAFETY: `rect` is valid for the call.
        unsafe { GetClientRect(self.hwnd, &mut rect) }.context("read window size")?;
        Ok(PixelSize::new(
            u32::try_from(rect.right - rect.left).unwrap_or(0),
            u32::try_from(rect.bottom - rect.top).unwrap_or(0),
        ))
    }

    /// Dots per inch of the monitor the window is on. 96 means 100 % scaling.
    pub fn dpi(&self) -> u32 {
        // SAFETY: the window is live.
        unsafe { GetDpiForWindow(self.hwnd) }
    }

    /// Keeps the window out of screen captures, including this app's own, so
    /// an overlay of a monitor does not show itself. Needs Windows 10 2004.
    pub fn set_excluded_from_capture(&self, excluded: bool) -> Result<()> {
        let affinity = if excluded {
            WDA_EXCLUDEFROMCAPTURE
        } else {
            WDA_NONE
        };
        // SAFETY: the window is live and owned by this thread.
        unsafe { SetWindowDisplayAffinity(self.hwnd, affinity) }.context("set capture exclusion")
    }
}

impl Drop for OverlayWindow {
    fn drop(&mut self) {
        // SAFETY: the window is owned by this value and destroyed once. The
        // call fails harmlessly on a thread that does not own the window.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

fn module_instance() -> Result<windows::Win32::Foundation::HMODULE> {
    // SAFETY: a null name asks for the module of the running executable.
    unsafe { GetModuleHandleW(None) }.context("get module handle")
}

fn register_class() -> Result<()> {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    let registered = *REGISTERED.get_or_init(|| {
        let Ok(instance) = module_instance() else {
            return false;
        };
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        // SAFETY: `class` is fully initialised and outlives the call.
        unsafe { RegisterClassExW(&class) != 0 }
    });
    if registered {
        Ok(())
    } else {
        Err(PlatformError::Os {
            context: "register window class",
            source: windows::core::Error::from_thread(),
        })
    }
}

extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        // Nothing is ever painted into the window itself.
        WM_ERASEBKGND => LRESULT(1),
        // The whole surface drags the window. The system then moves it on its
        // own, without a round trip through application code per mouse move.
        WM_NCHITTEST => LRESULT(HTCAPTION as isize),
        // The window moved to a monitor with another scale factor. Taking the
        // suggested rectangle keeps its apparent size.
        WM_DPICHANGED => {
            // SAFETY: for this message the system passes a pointer to a RECT
            // that is valid for the duration of the message.
            if let Some(suggested) = unsafe { (lparam.0 as *const RECT).as_ref() } {
                // SAFETY: the window is live: it is receiving this message.
                let _ = unsafe {
                    SetWindowPos(
                        hwnd,
                        None,
                        suggested.left,
                        suggested.top,
                        suggested.right - suggested.left,
                        suggested.bottom - suggested.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                };
            }
            LRESULT(0)
        }
        // SAFETY: forwarding the unchanged arguments of this message.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// Switches the current thread to per-monitor DPI awareness and switches back
/// when dropped. A window keeps the awareness it was created with.
#[derive(Debug)]
pub(crate) struct ThreadDpiAwareness(DPI_AWARENESS_CONTEXT);

impl ThreadDpiAwareness {
    pub(crate) fn per_monitor() -> Self {
        // SAFETY: the context value is a system constant.
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for ThreadDpiAwareness {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            // SAFETY: the value was returned by the system for this thread.
            unsafe { SetThreadDpiAwarenessContext(self.0) };
        }
    }
}
