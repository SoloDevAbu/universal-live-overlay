//! The native window an overlay is shown in.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::sync::OnceLock;

use ulo_core::forward::PointerButton;
use ulo_core::interact::Grip;
use ulo_core::shadow::ShadowLayout;
use ulo_core::{Point, Rect};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, ClientToScreen,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetCapture, GetKeyState, ReleaseCapture, SetCapture, TME_LEAVE,
    TRACKMOUSEEVENT, TrackMouseEvent, VK_LBUTTON, VK_MBUTTON, VK_MENU, VK_RBUTTON, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CreateWindowExW, DefWindowProcW, DestroyWindow, GW_HWNDNEXT, GWL_EXSTYLE,
    GetClientRect, GetSystemMetrics, GetWindow, GetWindowDisplayAffinity, GetWindowLongPtrW,
    GetWindowRect, HTCLIENT, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, IDC_ARROW, IDC_HAND, IDC_NO,
    IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE, IsWindowVisible, LWA_ALPHA, LoadCursorW,
    MA_NOACTIVATE, MSG, PBT_APMRESUMEAUTOMATIC, PM_NOREMOVE, PeekMessageW, RegisterClassExW,
    SM_SWAPBUTTON, SPI_SETWORKAREA, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SetCursor, SetLayeredWindowAttributes, SetWindowDisplayAffinity,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, ULW_ALPHA, UpdateLayeredWindow,
    WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_CAPTURECHANGED, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_ERASEBKGND, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDBLCLK,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEFIRST, WM_MOUSEHWHEEL, WM_MOUSELAST,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_POWERBROADCAST, WM_RBUTTONDBLCLK, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_SETCURSOR, WM_SETTINGCHANGE, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{PCWSTR, w};

use crate::error::{Context, PlatformError, Result};
use crate::frame::PixelSize;

const CLASS_NAME: PCWSTR = w!("UniversalLiveOverlay.Overlay");
const SHADOW_CLASS_NAME: PCWSTR = w!("UniversalLiveOverlay.Shadow");
/// The pointer left the window. Sent after [`OverlayWindow::watch_pointer`].
pub(crate) const WM_MOUSELEAVE: u32 = 0x02A3;

/// What the pointer did on an overlay window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PointerAction {
    /// A button went down. `clicks` is 2 for the second press of a double
    /// click.
    Down { button: PointerButton, clicks: u8 },
    /// The pointer moved.
    Move,
    /// A button came up.
    Up { button: PointerButton },
    /// The wheel turned: to the right by `x`, away from the user by `y`,
    /// in the system's unit.
    Wheel { x: i32, y: i32 },
    /// The pointer left the window.
    Leave,
    /// The window no longer gets the pointer's moves outside itself: it let
    /// go, or the system took the pointer away.
    CaptureLost,
}

/// Something the pointer did, as the window procedure saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PointerEvent {
    /// The window's handle value, see [`OverlayWindow::raw_handle`].
    pub(crate) window: isize,
    pub(crate) action: PointerAction,
    /// Where the pointer was, in desktop pixels. Meaningless for
    /// [`PointerAction::Leave`] and [`PointerAction::CaptureLost`].
    pub(crate) at: Point,
    /// The keys and buttons held at the time.
    pub(crate) held: HeldKeys,
}

/// What was held when the pointer did something. The thread can be behind,
/// and by the time it acts on the event all of it may be up again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct HeldKeys {
    /// The mouse message's own account, in `MK_` bits.
    pub(crate) named: u16,
    /// Alt, which mouse messages say nothing of. An interactive overlay then
    /// answers the pointer like any other.
    pub(crate) alt: bool,
    /// The system itself says that the button of this press went down. It
    /// does not for a message that a program posted.
    pub(crate) by_hand: bool,
}

thread_local! {
    /// What the window procedure saw and the overlay thread has not handled
    /// yet. The procedure runs inside the thread's message pump and cannot
    /// reach the thread's state, so it leaves a note here.
    static POINTER_EVENTS: RefCell<Vec<PointerEvent>> = const { RefCell::new(Vec::new()) };
    /// Set when the system told a window of this thread that the monitors
    /// changed or that the computer woke up.
    static DESKTOP_CHANGED: Cell<bool> = const { Cell::new(false) };
}

/// Whether the monitors changed or the computer woke up since the last call.
/// The system tells every window, shown or not, so this works as long as the
/// thread has one.
pub(crate) fn take_desktop_change() -> bool {
    DESKTOP_CHANGED.take()
}

/// Whether [`take_desktop_change`] would say yes.
pub(crate) fn desktop_change_waits() -> bool {
    DESKTOP_CHANGED.get()
}

/// Takes what the pointer did on this thread's overlay windows since the
/// last call, oldest first.
pub(crate) fn take_pointer_events() -> Vec<PointerEvent> {
    POINTER_EVENTS.with(|events| std::mem::take(&mut *events.borrow_mut()))
}

/// Notes what a mouse message says, whose `wparam` is given.
fn note_pointer(hwnd: HWND, action: PointerAction, at: Point, wparam: WPARAM) {
    // The state as of the message, and the state now for an Alt that this
    // thread has not heard of: the key goes to the application in front.
    // SAFETY: the calls take any key code and have no other requirements.
    let (then, now) = unsafe {
        let alt = i32::from(VK_MENU.0);
        (GetKeyState(alt) < 0, GetAsyncKeyState(alt) < 0)
    };
    let by_hand = match action {
        // SAFETY: as above.
        PointerAction::Down { button, .. } => unsafe { GetKeyState(key_of(button)) < 0 },
        _ => false,
    };
    let held = HeldKeys {
        named: wparam.0 as u16,
        alt: then || now,
        by_hand,
    };
    POINTER_EVENTS.with(|events| {
        events.borrow_mut().push(PointerEvent {
            window: hwnd.0 as isize,
            action,
            at,
            held,
        });
    });
}

/// The key code of a mouse button.
fn key_of(button: PointerButton) -> i32 {
    i32::from(match button {
        PointerButton::Left => VK_LBUTTON.0,
        PointerButton::Right => VK_RBUTTON.0,
        PointerButton::Middle => VK_MBUTTON.0,
    })
}

/// Whether a button that went down on one of this thread's windows came up
/// where the thread does not hear of it: outside, before the window had
/// captured the pointer. A release that is still in the queue is none.
pub(crate) fn is_released_elsewhere(button: PointerButton) -> bool {
    // SAFETY: plain calls that take any values.
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    // The state right now is that of the physical buttons.
    let physical = match button {
        PointerButton::Left if swapped => PointerButton::Right,
        PointerButton::Right if swapped => PointerButton::Left,
        other => other,
    };
    // SAFETY: as above; `message` is valid for the call, which leaves the
    // queue as it is.
    unsafe {
        if GetAsyncKeyState(key_of(physical)) < 0 {
            return false;
        }
        let mut message = MSG::default();
        !PeekMessageW(&mut message, None, WM_MOUSEFIRST, WM_MOUSELAST, PM_NOREMOVE).as_bool()
    }
}

/// Keys that change what a drag does, as they are held right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct DragKeys {
    /// Alt: do not snap.
    pub(crate) no_snap: bool,
    /// Shift: keep the proportions if they are free, free them if they are kept.
    pub(crate) flip_aspect_lock: bool,
}

/// Reads the keys as of the last message this thread took from its queue.
pub(crate) fn drag_keys() -> DragKeys {
    // SAFETY: the call takes any key code and has no other requirements.
    let held = |key: u16| unsafe { GetKeyState(i32::from(key)) } < 0;
    DragKeys {
        no_snap: held(VK_MENU.0),
        flip_aspect_lock: held(VK_SHIFT.0),
    }
}

/// Shows the pointer over the picture of an interactive overlay: a hand, or
/// a sign that the source did not take the last input.
pub(crate) fn show_forwarding_cursor(refused: bool) {
    set_cursor(if refused { IDC_NO } else { IDC_HAND });
}

/// Shows the pointer that tells what pressing the button here would do:
/// the arrow on the body and the controls, a resize arrow along the edges.
pub(crate) fn show_cursor_for(grip: Grip) {
    let shape = match grip {
        Grip::Move => IDC_ARROW,
        Grip::Resize(edges) => {
            let horizontal = edges.left || edges.right;
            let vertical = edges.top || edges.bottom;
            if horizontal && vertical {
                if edges.left == edges.top {
                    IDC_SIZENWSE
                } else {
                    IDC_SIZENESW
                }
            } else if horizontal {
                IDC_SIZEWE
            } else {
                IDC_SIZENS
            }
        }
    };
    set_cursor(shape);
}

fn set_cursor(shape: PCWSTR) {
    // SAFETY: a system cursor needs no module, and showing it has no
    // requirements. A cursor that cannot be loaded leaves the pointer as it is.
    unsafe {
        if let Ok(cursor) = LoadCursorW(None, shape) {
            SetCursor(Some(cursor));
        }
    }
}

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

    /// Makes every move of the pointer come to this window, also outside
    /// it, until [`OverlayWindow::release_pointer`]. For a drag.
    pub(crate) fn capture_pointer(&self) {
        // SAFETY: the window is live and owned by this thread.
        unsafe { SetCapture(self.hwnd) };
    }

    /// Whether [`OverlayWindow::capture_pointer`] holds right now.
    pub(crate) fn has_captured_pointer(&self) -> bool {
        // SAFETY: a plain call without arguments.
        unsafe { GetCapture() == self.hwnd }
    }

    /// Ends [`OverlayWindow::capture_pointer`], if this window has the pointer.
    pub(crate) fn release_pointer(&self) {
        // SAFETY: plain calls; releasing affects only this thread's capture.
        unsafe {
            if GetCapture() == self.hwnd {
                let _ = ReleaseCapture();
            }
        }
    }

    /// Asks the system to say when the pointer leaves the window. It says
    /// so once; ask again when the pointer is back.
    pub(crate) fn watch_pointer(&self) {
        let mut track = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: self.hwnd,
            dwHoverTime: 0,
        };
        // SAFETY: `track` is fully initialised and valid for the call.
        let _ = unsafe { TrackMouseEvent(&mut track) };
    }

    /// Puts the window above the others of its kind (always-on-top or not)
    /// without giving it focus.
    pub(crate) fn raise(&self) {
        // SAFETY: the window is live and owned by this thread.
        let _ = unsafe {
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
            )
        };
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
            // An interactive overlay passes double clicks on.
            style: CS_DBLCLKS,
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

/// Whether a window class is that of an overlay or of its shadow.
pub(crate) fn is_overlay_class(name: &str) -> bool {
    // SAFETY: both are static, null-terminated strings.
    [CLASS_NAME, SHADOW_CLASS_NAME]
        .iter()
        .any(|class| unsafe { class.to_string() }.is_ok_and(|class| class == name))
}

/// The two low words of `lparam`, each signed: the point of a mouse message.
fn signed_halves(lparam: LPARAM) -> Point {
    Point {
        x: i32::from(lparam.0 as u16 as i16),
        y: i32::from((lparam.0 >> 16) as u16 as i16),
    }
}

/// A point of the window's client area, from a mouse message, in desktop pixels.
fn desktop_point(hwnd: HWND, lparam: LPARAM) -> Point {
    // The pointer can be left of or above the window while it is captured.
    let Point { x, y } = signed_halves(lparam);
    let mut point = POINT { x, y };
    // SAFETY: `point` is valid for the call.
    let _ = unsafe { ClientToScreen(hwnd, &mut point) };
    Point {
        x: point.x,
        y: point.y,
    }
}

extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let nowhere = Point { x: 0, y: 0 };
    match message {
        // Nothing is ever painted into the window itself.
        WM_ERASEBKGND => LRESULT(1),
        // The window moved to a monitor with another scale factor. It keeps
        // the rectangle it was given: the overlay thread decides what size
        // an overlay has on another monitor (`ulo_core::interact`).
        WM_DPICHANGED => LRESULT(0),
        WM_DISPLAYCHANGE => {
            DESKTOP_CHANGED.set(true);
            LRESULT(0)
        }
        // The taskbar moved, or another program took an edge of the screen.
        WM_SETTINGCHANGE if wparam.0 as u32 == SPI_SETWORKAREA.0 => {
            DESKTOP_CHANGED.set(true);
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            if wparam.0 as u32 == PBT_APMRESUMEAUTOMATIC {
                DESKTOP_CHANGED.set(true);
            }
            LRESULT(1)
        }
        // The pointer is only noted here; the overlay thread acts on it
        // after the message pump. The position is turned into desktop
        // pixels now, while the window is where the message found it.
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDBLCLK
        | WM_MBUTTONDBLCLK => {
            let button = match message {
                WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => PointerButton::Left,
                WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => PointerButton::Right,
                _ => PointerButton::Middle,
            };
            let double = matches!(
                message,
                WM_LBUTTONDBLCLK | WM_RBUTTONDBLCLK | WM_MBUTTONDBLCLK
            );
            let action = PointerAction::Down {
                button,
                clicks: if double { 2 } else { 1 },
            };
            note_pointer(hwnd, action, desktop_point(hwnd, lparam), wparam);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            note_pointer(
                hwnd,
                PointerAction::Move,
                desktop_point(hwnd, lparam),
                wparam,
            );
            LRESULT(0)
        }
        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP => {
            let button = match message {
                WM_LBUTTONUP => PointerButton::Left,
                WM_RBUTTONUP => PointerButton::Right,
                _ => PointerButton::Middle,
            };
            note_pointer(
                hwnd,
                PointerAction::Up { button },
                desktop_point(hwnd, lparam),
                wparam,
            );
            LRESULT(0)
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let delta = i32::from((wparam.0 >> 16) as u16 as i16);
            let action = if message == WM_MOUSEWHEEL {
                PointerAction::Wheel { x: 0, y: delta }
            } else {
                PointerAction::Wheel { x: delta, y: 0 }
            };
            // These come with a place on the screen already.
            note_pointer(hwnd, action, signed_halves(lparam), wparam);
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            note_pointer(hwnd, PointerAction::Leave, nowhere, WPARAM(0));
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            note_pointer(hwnd, PointerAction::CaptureLost, nowhere, WPARAM(0));
            LRESULT(0)
        }
        // A click never takes focus from the application the user works in.
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        // Inside the window the overlay thread picks the pointer's shape
        // with every move; the system must not put its own back.
        WM_SETCURSOR if (lparam.0 & 0xFFFF) as u32 == HTCLIENT => LRESULT(1),
        // SAFETY: forwarding the unchanged arguments of this message.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// The soft shadow under an overlay: a window of its own right below the
/// overlay's, which the mouse passes through. Its picture is painted once
/// for a size and then only moved, so a shadow costs nothing while the
/// overlay shows frames.
#[derive(Debug)]
pub(crate) struct ShadowWindow {
    hwnd: HWND,
    /// What the picture was painted for.
    painted: Option<(ShadowLayout, u8)>,
}

impl ShadowWindow {
    /// Creates the window, hidden and without a picture.
    pub(crate) fn new() -> Result<Self> {
        use_physical_pixels_on_this_thread();
        register_shadow_class()?;
        // SAFETY: the class is registered, the strings are static and no
        // creation parameter is passed.
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                SHADOW_CLASS_NAME,
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(module_instance()?.into()),
                None,
            )
        }
        .context("create shadow window")?;
        Ok(Self {
            hwnd,
            painted: None,
        })
    }

    /// Puts the shadow where `layout` says, painting it anew only when its
    /// size, shape or `opacity_percent` changed.
    pub(crate) fn place(&mut self, layout: &ShadowLayout, opacity_percent: u8) -> Result<()> {
        let same_picture = self.painted.is_some_and(|(painted, opacity)| {
            opacity == opacity_percent
                && painted.frame.size() == layout.frame.size()
                && (painted.reach, painted.drop, painted.radius)
                    == (layout.reach, layout.drop, layout.radius)
        });
        if same_picture {
            // SAFETY: the window is live and owned by this thread.
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    None,
                    layout.frame.x,
                    layout.frame.y,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE,
                )
            }
            .context("move shadow window")?;
        } else {
            self.paint(layout, opacity_percent)?;
        }
        self.painted = Some((*layout, opacity_percent));
        Ok(())
    }

    fn paint(&self, layout: &ShadowLayout, opacity_percent: u8) -> Result<()> {
        let (width, height) = (layout.frame.width, layout.frame.height);
        let (Ok(bitmap_width), Ok(bitmap_height)) = (i32::try_from(width), i32::try_from(height))
        else {
            return Err(PlatformError::InvalidArgument("the shadow is too large"));
        };
        if width == 0 || height == 0 {
            return Err(PlatformError::InvalidArgument("the shadow has no size"));
        }
        let alpha = layout.paint();
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: bitmap_width,
                // Negative: rows from the top.
                biHeight: -bitmap_height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let position = POINT {
            x: layout.frame.x,
            y: layout.frame.y,
        };
        let size = SIZE {
            cx: bitmap_width,
            cy: bitmap_height,
        };
        let origin = POINT::default();
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (u32::from(opacity_percent.min(100)) * 255 / 100) as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: every pointer refers to a local that outlives the calls.
        // The bitmap's memory is `width * height` pixels of four bytes, as
        // asked for, and is written only while the bitmap exists. Everything
        // created here is deleted before returning.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return Err(PlatformError::Os {
                    context: "create shadow drawing context",
                    source: windows::core::Error::from_thread(),
                });
            }
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0);
            let result = match bitmap {
                Ok(bitmap) if !bits.is_null() => {
                    let pixels = std::slice::from_raw_parts_mut(bits.cast::<u32>(), alpha.len());
                    // Black, so the premultiplied colour is zero: only alpha.
                    for (pixel, value) in pixels.iter_mut().zip(&alpha) {
                        *pixel = u32::from(*value) << 24;
                    }
                    let before = SelectObject(dc, bitmap.into());
                    let updated = UpdateLayeredWindow(
                        self.hwnd,
                        None,
                        Some(&position),
                        Some(&size),
                        Some(dc),
                        Some(&origin),
                        COLORREF(0),
                        Some(&blend),
                        ULW_ALPHA,
                    )
                    .context("show shadow picture");
                    SelectObject(dc, before);
                    let _ = DeleteObject(bitmap.into());
                    updated
                }
                Ok(bitmap) => {
                    let _ = DeleteObject(bitmap.into());
                    Err(PlatformError::InvalidArgument("no shadow bitmap"))
                }
                Err(error) => Err(PlatformError::Os {
                    context: "create shadow bitmap",
                    source: error,
                }),
            };
            let _ = DeleteDC(dc);
            result
        }
    }

    /// Puts the shadow right below `overlay` in the stacking order, in the
    /// always-on-top group or out of it like the overlay.
    pub(crate) fn put_below(&self, overlay: &OverlayWindow) {
        // SAFETY: both windows are live and owned by this thread.
        unsafe {
            if !overlay.is_always_on_top() {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_NOTOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
                );
            }
            let _ = SetWindowPos(
                self.hwnd,
                Some(overlay.hwnd),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
            );
        }
    }

    /// Whether the shadow is the next window below `overlay`.
    pub(crate) fn is_below(&self, overlay: &OverlayWindow) -> bool {
        // SAFETY: the window is live.
        unsafe { GetWindow(overlay.hwnd, GW_HWNDNEXT) }.is_ok_and(|next| next == self.hwnd)
    }

    pub(crate) fn show(&self) {
        // SAFETY: the window is live and owned by this thread.
        let _ = unsafe { ShowWindow(self.hwnd, SW_SHOWNOACTIVATE) };
    }

    pub(crate) fn hide(&self) {
        // SAFETY: as above.
        let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
    }

    pub(crate) fn is_visible(&self) -> bool {
        // SAFETY: the window is live.
        unsafe { IsWindowVisible(self.hwnd) }.as_bool()
    }

    /// Where the shadow's window is, in desktop pixels.
    pub(crate) fn rect(&self) -> Option<Rect> {
        let mut rect = RECT::default();
        // SAFETY: `rect` is valid for the call.
        unsafe { GetWindowRect(self.hwnd, &mut rect) }.ok()?;
        Some(Rect::new(
            rect.left,
            rect.top,
            u32::try_from(rect.right - rect.left).unwrap_or(0),
            u32::try_from(rect.bottom - rect.top).unwrap_or(0),
        ))
    }

    /// Keeps the shadow out of screen captures, like its overlay.
    pub(crate) fn set_excluded_from_capture(&self, excluded: bool) -> Result<()> {
        let affinity = if excluded {
            WDA_EXCLUDEFROMCAPTURE
        } else {
            WDA_NONE
        };
        // SAFETY: the window is live and owned by this thread.
        unsafe { SetWindowDisplayAffinity(self.hwnd, affinity) }.context("set capture exclusion")
    }

    pub(crate) fn is_excluded_from_capture(&self) -> bool {
        let mut affinity = 0u32;
        // SAFETY: `affinity` is valid for the call.
        unsafe { GetWindowDisplayAffinity(self.hwnd, &mut affinity) }.is_ok()
            && affinity == WDA_EXCLUDEFROMCAPTURE.0
    }
}

impl Drop for ShadowWindow {
    fn drop(&mut self) {
        // SAFETY: the window is owned by this value and destroyed once.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

extern "system" fn shadow_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        // SAFETY: forwarding the unchanged arguments of this message.
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

fn register_shadow_class() -> Result<()> {
    static REGISTERED: OnceLock<bool> = OnceLock::new();
    let registered = *REGISTERED.get_or_init(|| {
        let Ok(instance) = module_instance() else {
            return false;
        };
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(shadow_proc),
            hInstance: instance.into(),
            lpszClassName: SHADOW_CLASS_NAME,
            ..Default::default()
        };
        // SAFETY: `class` is fully initialised and outlives the call.
        unsafe { RegisterClassExW(&class) != 0 }
    });
    if registered {
        Ok(())
    } else {
        Err(PlatformError::Os {
            context: "register shadow window class",
            source: windows::core::Error::from_thread(),
        })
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
