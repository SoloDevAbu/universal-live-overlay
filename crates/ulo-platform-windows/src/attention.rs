//! Shows a window of the app above all others without making it the active
//! one, so that the keyboard stays with the program the user is typing in.

use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::UI::Shell::{IVirtualDesktopManager, VirtualDesktopManager};
use windows::Win32::UI::WindowsAndMessaging::{
    GW_HWNDPREV, GWL_EXSTYLE, GetForegroundWindow, GetWindow, GetWindowLongPtrW,
    GetWindowPlacement, HWND_NOTOPMOST, HWND_TOPMOST, IsIconic, IsWindowVisible,
    SET_WINDOW_POS_FLAGS, SW_HIDE, SW_SHOWMINIMIZED, SW_SHOWMINNOACTIVE, SW_SHOWNA,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetForegroundWindow,
    SetWindowPlacement, SetWindowPos, ShowWindow, WINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED,
    WS_EX_TOPMOST,
};
use windows::core::GUID;

/// What is left behind when the window goes back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leave {
    Open,
    Minimized,
    Hidden,
}

/// What [`raise`] changes about a window and what is around it. The default
/// leaves things as they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Place {
    /// The nearest window in front of it, those always on top left out.
    in_front: Option<isize>,
    /// The window the user was working in.
    active: Option<isize>,
    /// The virtual desktop it is on, if that is not the one in use.
    desktop: Option<GUID>,
    /// It is minimized, and was maximized before that.
    back_to_maximized: bool,
}

/// To be asked before [`raise`].
pub fn place(window: isize) -> Place {
    // SAFETY: all calls in this file only take a window handle and answer an
    // invalid one with an error.
    let active = unsafe { GetForegroundWindow() };
    Place {
        in_front: in_front_of(window),
        desktop: other_desktop(handle(window)),
        active: (!active.is_invalid()).then_some(active.0 as isize),
        back_to_maximized: placement(handle(window)).is_some_and(|placement| {
            placement.showCmd == SW_SHOWMINIMIZED.0.cast_unsigned()
                && placement.flags.contains(WPF_RESTORETOMAXIMIZED)
        }),
    }
}

fn in_front_of(window: isize) -> Option<isize> {
    let mut next = handle(window);
    // Windows can change their order meanwhile, so it is not walked for ever.
    for _ in 0..10_000 {
        // SAFETY: see `place`.
        next = unsafe { GetWindow(next, GW_HWNDPREV) }.ok()?;
        if next.is_invalid() {
            return None;
        }
        // SAFETY: see `place`.
        let visible = unsafe { IsWindowVisible(next) }.as_bool();
        if visible && !is_topmost(next) {
            return Some(next.0 as isize);
        }
    }
    None
}

fn is_topmost(window: HWND) -> bool {
    // SAFETY: see `place`.
    let style = unsafe { GetWindowLongPtrW(window, GWL_EXSTYLE) };
    style & (WS_EX_TOPMOST.0 as isize) != 0
}

fn placement(window: HWND) -> Option<WINDOWPLACEMENT> {
    let mut placement = WINDOWPLACEMENT {
        length: size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    // SAFETY: see `place`; the structure says how large it is.
    unsafe { GetWindowPlacement(window, &raw mut placement) }.ok()?;
    Some(placement)
}

/// Shows the window, also from hidden or minimized, above all others.
pub fn raise(window: isize) {
    let window = handle(window);
    if other_desktop(window).is_some() {
        // A window that was hidden is shown on the desktop in use.
        // SAFETY: see `place`.
        let _ = unsafe { ShowWindow(window, SW_HIDE) };
    }
    // SAFETY: see `place`.
    unsafe {
        // The first one would also take a maximized window back to its
        // normal size.
        let how = if IsIconic(window).as_bool() {
            SW_SHOWNOACTIVATE
        } else {
            SW_SHOWNA
        };
        let _ = ShowWindow(window, how);
        let _ = SetWindowPos(window, Some(HWND_TOPMOST), 0, 0, 0, 0, IN_PLACE);
    }
}

/// Takes [`raise`] back. If the user has clicked into the window, the
/// program they came from gets the keyboard again.
pub fn lower(window: isize, how: Leave, place: Place) {
    let handle = handle(window);
    // SAFETY: see `place`.
    unsafe {
        if let Some(active) = place.active
            && active != window
            && GetForegroundWindow() == handle
        {
            let _ = SetForegroundWindow(self::handle(active));
        }
        let _ = SetWindowPos(handle, Some(HWND_NOTOPMOST), 0, 0, 0, 0, IN_PLACE);
        match how {
            Leave::Open => {
                // If nothing was in front of it, the user may have gone to
                // another program meanwhile.
                let front = place.in_front.map(self::handle).or_else(|| {
                    let active = GetForegroundWindow();
                    let other = !active.is_invalid() && active != handle;
                    (other && !is_topmost(active)).then_some(active)
                });
                if let Some(front) = front {
                    let _ = SetWindowPos(handle, Some(front), 0, 0, 0, 0, IN_PLACE);
                }
            }
            Leave::Minimized => {
                let _ = ShowWindow(handle, SW_SHOWMINNOACTIVE);
                if place.back_to_maximized
                    && let Some(mut placement) = placement(handle)
                {
                    placement.showCmd = SW_SHOWMINNOACTIVE.0.cast_unsigned();
                    placement.flags |= WPF_RESTORETOMAXIMIZED;
                    let _ = SetWindowPlacement(handle, &raw const placement);
                }
            }
            Leave::Hidden => hide(window),
        }
    }
    if let Some(desktop) = place.desktop {
        // Without it the window stays on the desktop in use.
        let _ = with_desktops(|desktops| {
            // SAFETY: the pointer is valid for the call, which only reads it.
            unsafe { desktops.MoveWindowToDesktop(handle, &raw const desktop) }.ok()
        });
    }
}

/// The virtual desktop of a window that is not on the one in use.
fn other_desktop(window: HWND) -> Option<GUID> {
    with_desktops(|desktops| {
        // SAFETY: see `place`.
        unsafe {
            let here = desktops.IsWindowOnCurrentVirtualDesktop(window).ok()?;
            if here.as_bool() {
                return None;
            }
            desktops.GetWindowDesktopId(window).ok()
        }
    })
    // A hidden window is on none.
    .filter(|desktop| *desktop != GUID::zeroed())
}

fn with_desktops<T>(work: impl FnOnce(&IVirtualDesktopManager) -> Option<T>) -> Option<T> {
    // SAFETY: every successful start of COM on this thread is ended below,
    // after the last use of what was created. Where the thread has started it
    // in another way that one serves as well.
    unsafe {
        let started = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let desktops = CoCreateInstance(&VirtualDesktopManager, None, CLSCTX_ALL);
        let result = desktops.ok().and_then(|desktops| work(&desktops));
        if started {
            CoUninitialize();
        }
        result
    }
}

pub fn hide(window: isize) {
    // SAFETY: see `place`.
    unsafe {
        let _ = ShowWindow(handle(window), SW_HIDE);
    }
}

const IN_PLACE: SET_WINDOW_POS_FLAGS =
    SET_WINDOW_POS_FLAGS(SWP_NOMOVE.0 | SWP_NOSIZE.0 | SWP_NOACTIVATE.0);

fn handle(window: isize) -> HWND {
    HWND(window as *mut core::ffi::c_void)
}
