//! Shows a window of the app above all others without making it the active
//! one, so that the keyboard stays with the program the user is typing in.

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    GW_HWNDPREV, GWL_EXSTYLE, GetForegroundWindow, GetWindow, GetWindowLongPtrW, HWND_NOTOPMOST,
    HWND_TOPMOST, IsWindowVisible, SET_WINDOW_POS_FLAGS, SW_HIDE, SW_MINIMIZE, SW_SHOWMINNOACTIVE,
    SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetForegroundWindow, SetWindowPos,
    ShowWindow, WS_EX_TOPMOST,
};

/// Where the window goes back to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leave {
    /// Open, behind this window if there is one.
    Shown(Option<isize>),
    Minimized,
    Hidden,
}

/// The nearest window in front of this one, those that are always on top
/// left out.
pub fn window_in_front(window: isize) -> Option<isize> {
    let mut next = handle(window);
    // Windows can change their order meanwhile, so it is not walked for ever.
    for _ in 0..10_000 {
        // SAFETY: only takes a window handle and answers an invalid one with
        // an error, like all calls in this file.
        next = unsafe { GetWindow(next, GW_HWNDPREV) }.ok()?;
        if next.is_invalid() {
            return None;
        }
        // SAFETY: as above.
        let (visible, style) =
            unsafe { (IsWindowVisible(next), GetWindowLongPtrW(next, GWL_EXSTYLE)) };
        let topmost = style & (WS_EX_TOPMOST.0 as isize) != 0;
        if visible.as_bool() && !topmost {
            return Some(next.0 as isize);
        }
    }
    None
}

/// Shows the window, also from hidden or minimized, above all others.
pub fn raise(window: isize) {
    let window = handle(window);
    // SAFETY: as above.
    unsafe {
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(window, Some(HWND_TOPMOST), 0, 0, 0, 0, IN_PLACE);
    }
}

/// Takes [`raise`] back. If the user has clicked into the window, the
/// program they came from gets the keyboard again.
pub fn lower(window: isize, how: Leave) {
    let handle = handle(window);
    // SAFETY: as above.
    unsafe {
        let active = GetForegroundWindow() == handle;
        let _ = SetWindowPos(handle, Some(HWND_NOTOPMOST), 0, 0, 0, 0, IN_PLACE);
        match how {
            Leave::Shown(None) => {}
            Leave::Shown(Some(front)) => {
                let front = self::handle(front);
                let _ = SetWindowPos(handle, Some(front), 0, 0, 0, 0, IN_PLACE);
                if active {
                    let _ = SetForegroundWindow(front);
                }
            }
            // The first one also makes the next window the active one.
            Leave::Minimized if active => drop(ShowWindow(handle, SW_MINIMIZE)),
            Leave::Minimized => drop(ShowWindow(handle, SW_SHOWMINNOACTIVE)),
            Leave::Hidden => hide(window),
        }
    }
}

pub fn hide(window: isize) {
    // SAFETY: as above.
    unsafe {
        let _ = ShowWindow(handle(window), SW_HIDE);
    }
}

const IN_PLACE: SET_WINDOW_POS_FLAGS =
    SET_WINDOW_POS_FLAGS(SWP_NOMOVE.0 | SWP_NOSIZE.0 | SWP_NOACTIVATE.0);

fn handle(window: isize) -> HWND {
    HWND(window as *mut core::ffi::c_void)
}
