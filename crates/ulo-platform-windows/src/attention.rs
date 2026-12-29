//! Shows a window of the app above all others without making it the active
//! one, so that the keyboard stays with the program the user is typing in.

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    HWND_NOTOPMOST, HWND_TOPMOST, SW_HIDE, SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SetWindowPos, ShowWindow,
};

/// What to leave behind when the window goes back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leave {
    Shown,
    Minimized,
    Hidden,
}

/// Shows the window, also from hidden or minimized, above all others.
pub fn raise(window: isize) {
    let window = handle(window);
    // SAFETY: both only take a window handle and answer an invalid one with
    // an error.
    unsafe {
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        let _ = SetWindowPos(window, Some(HWND_TOPMOST), 0, 0, 0, 0, IN_PLACE);
    }
}

/// Takes [`raise`] back.
pub fn lower(window: isize, how: Leave) {
    let handle = handle(window);
    // SAFETY: as above.
    unsafe {
        let _ = SetWindowPos(handle, Some(HWND_NOTOPMOST), 0, 0, 0, 0, IN_PLACE);
        match how {
            Leave::Shown => {}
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

const IN_PLACE: windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS =
    windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(
        SWP_NOMOVE.0 | SWP_NOSIZE.0 | SWP_NOACTIVATE.0,
    );

fn handle(window: isize) -> HWND {
    HWND(window as *mut core::ffi::c_void)
}
