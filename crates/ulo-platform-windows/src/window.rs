//! The native window an overlay is shown in.

use std::sync::OnceLock;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWL_EXSTYLE, GetClientRect,
    GetWindowDisplayAffinity, GetWindowLongPtrW, GetWindowRect, HWND_NOTOPMOST, HWND_TOPMOST,
    IsWindowVisible, LWA_ALPHA, RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetLayeredWindowAttributes, SetWindowDisplayAffinity,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_DPICHANGED,
    WM_ERASEBKGND, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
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
/// a message loop. All coordinates are physical pixels: creating the first
/// window switches the thread to per-monitor DPI awareness for good, so the
/// system never scales an overlay or the sizes reported for it, whatever the
/// manifest of the executable says.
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
        use_physical_pixels_on_this_thread();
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

    /// Moves and resizes the window. It keeps its place in the stacking
    /// order and does not take focus.
    pub fn set_rect(&self, rect: WindowRect) -> Result<()> {
        // SAFETY: the window is live and owned by this thread.
        unsafe {
            SetWindowPos(
                self.hwnd,
                None,
                rect.x,
                rect.y,
                i32::try_from(rect.width).unwrap_or(i32::MAX),
                i32::try_from(rect.height).unwrap_or(i32::MAX),
                SWP_NOACTIVATE | SWP_NOZORDER,
            )
        }
        .context("move overlay window")
    }

    /// Where the window is, in physical pixels of the virtual screen.
    pub fn rect(&self) -> Result<WindowRect> {
        let mut rect = RECT::default();
        // SAFETY: `rect` is valid for the call.
        unsafe { GetWindowRect(self.hwnd, &mut rect) }.context("read window position")?;
        Ok(WindowRect {
            x: rect.left,
            y: rect.top,
            width: u32::try_from(rect.right - rect.left).unwrap_or(0),
            height: u32::try_from(rect.bottom - rect.top).unwrap_or(0),
        })
    }

    /// Whether the window is shown.
    pub fn is_visible(&self) -> bool {
        // SAFETY: the window is live.
        unsafe { IsWindowVisible(self.hwnd) }.as_bool()
    }

    /// Keeps the window above ordinary windows, or lets it be covered like one.
    pub fn set_always_on_top(&self, on_top: bool) -> Result<()> {
        let after = if on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
        // SAFETY: the window is live and owned by this thread.
        unsafe {
            SetWindowPos(
                self.hwnd,
                Some(after),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
            )
        }
        .context("change stacking order")
    }

    /// Whether the window stays above ordinary windows.
    pub fn is_always_on_top(&self) -> bool {
        self.extended_style() & WS_EX_TOPMOST.0 != 0
    }

    /// Lets mouse input fall through to whatever is under the window, or
    /// makes the window take it again.
    ///
    /// Input only passes to windows of other applications when the window is
    /// both transparent to hit testing and layered. Its picture still comes
    /// from DirectComposition; the layer is given full opacity and never
    /// drawn into.
    pub fn set_click_through(&self, click_through: bool) -> Result<()> {
        let pass = (WS_EX_TRANSPARENT | WS_EX_LAYERED).0;
        let style = self.extended_style();
        let wanted = if click_through {
            style | pass
        } else {
            style & !pass
        };
        if wanted == style {
            return Ok(());
        }
        // SAFETY: the window is live and owned by this thread.
        unsafe {
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, wanted as isize);
            if click_through {
                SetLayeredWindowAttributes(self.hwnd, COLORREF(0), 255, LWA_ALPHA)
                    .context("make window layered")?;
            }
        }
        Ok(())
    }

    /// Whether mouse input falls through the window.
    pub fn is_click_through(&self) -> bool {
        self.extended_style() & WS_EX_TRANSPARENT.0 != 0
    }

    fn extended_style(&self) -> u32 {
        // SAFETY: the window is live.
        unsafe { GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32 }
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

    /// Whether the window is kept out of screen captures.
    pub fn is_excluded_from_capture(&self) -> bool {
        let mut affinity = 0u32;
        // SAFETY: `affinity` is valid for the call.
        unsafe { GetWindowDisplayAffinity(self.hwnd, &mut affinity) }.is_ok()
            && affinity == WDA_EXCLUDEFROMCAPTURE.0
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
        // The window moved to a monitor with another scale factor. It keeps
        // the rectangle it was given: positions and sizes are physical
        // pixels all the way up to the engine, which is the one to decide
        // whether an overlay should change size on another monitor.
        WM_DPICHANGED => LRESULT(0),
        // SAFETY: forwarding the unchanged arguments of this message.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// Switches the calling thread to per-monitor DPI awareness for good.
///
/// The setting decides how every later window call on the thread reports and
/// takes sizes, not only how a window is created. It therefore stays: an
/// overlay thread works in physical pixels from its first window on,
/// whatever the manifest of the executable says.
pub(crate) fn use_physical_pixels_on_this_thread() {
    // SAFETY: the context value is a system constant.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}
