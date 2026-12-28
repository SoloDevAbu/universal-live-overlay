//! What can be captured: the connected monitors and the windows of other
//! applications, described the way the engine lists them.
//!
//! Call these on a thread that is per-monitor DPI aware (the overlay thread
//! is), so every rectangle is in physical pixels.

use std::ffi::c_void;
use std::path::Path;

use ulo_core::Rect;
use ulo_core::desktop::DesktopLayout;
use ulo_core::engine::{MonitorInfo, SensitiveText, SourceList, WindowInfo};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, MAX_PATH, RECT};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    DISPLAY_DEVICEW, EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR,
    MONITORINFO, MONITORINFOEXW,
};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    QueryFullProcessImageNameW,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, InternalGetWindowText, IsIconic,
    IsWindow, IsWindowVisible, WS_CHILD, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};
use windows::core::{BOOL, PCWSTR, PWSTR, w};

/// `MONITORINFO::dwFlags` of the monitor that holds the taskbar.
const MONITORINFOF_PRIMARY: u32 = 1;
/// Asks `EnumDisplayDevicesW` for the device's interface path, which stays
/// the same across restarts, instead of its registry key.
const EDD_GET_DEVICE_INTERFACE_NAME: u32 = 1;
/// Class of the frame the system puts around every store app's window.
const STORE_APP_FRAME_CLASS: &str = "ApplicationFrameWindow";
/// Dots per inch at 100 % scaling.
const BASE_DPI: u32 = 96;

/// Window classes of the desktop itself. They are visible, have a title and
/// cover the screen, and are never what a user means by a window.
const SHELL_CLASSES: [&str; 4] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    // The inside of a store app, which leaves its frame while the app is
    // minimized. The frame is the window that people see.
    "Windows.UI.Core.CoreWindow",
];

/// The window handle behind an engine id.
pub(crate) fn window_handle(id: u64) -> HWND {
    HWND(id as usize as *mut c_void)
}

/// The monitor handle behind an engine id.
pub(crate) fn monitor_handle(id: u64) -> HMONITOR {
    HMONITOR(id as usize as *mut c_void)
}

pub(crate) fn window_id(hwnd: HWND) -> u64 {
    hwnd.0 as usize as u64
}

fn monitor_id(monitor: HMONITOR) -> u64 {
    monitor.0 as usize as u64
}

/// Every monitor, the primary one first, and every window of another
/// application that a user would recognize as a window, topmost first.
pub(crate) fn list() -> SourceList {
    let mut monitors: Vec<MonitorInfo> = monitor_handles()
        .into_iter()
        .filter_map(|monitor| monitor_info(monitor_id(monitor)))
        .collect();
    monitors.sort_by_key(|monitor| (!monitor.primary, monitor.bounds.x, monitor.bounds.y));
    let (cloaked, shown): (Vec<HWND>, Vec<HWND>) = window_handles()
        .into_iter()
        .filter(|hwnd| is_main_window(*hwnd))
        .partition(|hwnd| is_cloaked(*hwnd));
    let describe = |handles: Vec<HWND>| {
        handles
            .into_iter()
            .map(describe_window)
            .filter(|window| window.minimized || !window.bounds.is_empty())
            .collect()
    };
    SourceList {
        monitors,
        windows: describe(shown),
        out_of_sight: describe(cloaked),
    }
}

/// Describes one monitor, or `None` when the id is not a connected monitor.
pub(crate) fn monitor_info(id: u64) -> Option<MonitorInfo> {
    let monitor = monitor_handle(id);
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `info` is a MONITORINFOEXW with its size set, which the call
    // accepts in place of a MONITORINFO. An invalid handle makes it fail.
    let found = unsafe { GetMonitorInfoW(monitor, (&raw mut info).cast::<MONITORINFO>()) };
    if !found.as_bool() {
        return None;
    }
    let device = wide_to_string(&info.szDevice);
    let (mut dpi_x, mut dpi_y) = (BASE_DPI, BASE_DPI);
    // SAFETY: both out pointers refer to locals.
    let _ = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
    Some(MonitorInfo {
        id,
        name: display_name(&device),
        // The system's own name for the monitor ("\\\\.\\DISPLAY1") goes to
        // whichever is connected first, so it identifies nothing.
        stable_key: device_path(&info.szDevice).unwrap_or_default(),
        bounds: rect_of(info.monitorInfo.rcMonitor),
        scale_percent: dpi_x.max(1) * 100 / BASE_DPI,
        primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
    })
}

/// Where every monitor is on the desktop, with the part of it that the
/// taskbar leaves free and its scale. For moving overlays by hand.
pub(crate) fn desktop_layout() -> DesktopLayout {
    DesktopLayout::from_pixels(monitor_handles().into_iter().filter_map(|monitor| {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: `info` has its size set and is valid for the call.
        if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            return None;
        }
        let (mut dpi_x, mut dpi_y) = (BASE_DPI, BASE_DPI);
        // SAFETY: both out pointers refer to locals.
        let _ = unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
        Some((
            monitor_id(monitor),
            rect_of(info.rcMonitor),
            rect_of(info.rcWork),
            dpi_x.max(1) * 100 / BASE_DPI,
            info.dwFlags & MONITORINFOF_PRIMARY != 0,
        ))
    }))
}

/// Describes one window, or `None` when the id is not a window. Unlike
/// [`list`] this answers for any window, also one the list leaves out.
pub(crate) fn window_info(id: u64) -> Option<WindowInfo> {
    let hwnd = window_handle(id);
    window_exists(hwnd).then(|| describe_window(hwnd))
}

/// Whether `hwnd` is a window that exists right now.
pub(crate) fn window_exists(hwnd: HWND) -> bool {
    // SAFETY: the call accepts any value and reports whether it is a window.
    !hwnd.0.is_null() && unsafe { IsWindow(Some(hwnd)) }.as_bool()
}

fn monitor_handles() -> Vec<HMONITOR> {
    unsafe extern "system" fn collect(
        monitor: HMONITOR,
        _: HDC,
        _: *mut RECT,
        list: LPARAM,
    ) -> BOOL {
        // SAFETY: `list` is the pointer to the vector passed below, which
        // outlives the enumeration and is not touched meanwhile.
        unsafe { (*(list.0 as *mut Vec<HMONITOR>)).push(monitor) };
        true.into()
    }
    let mut handles: Vec<HMONITOR> = Vec::new();
    // SAFETY: the callback only runs during the call, with the vector alive.
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM((&raw mut handles) as isize),
        )
    };
    handles
}

/// Every top-level window, topmost first.
pub(crate) fn window_handles() -> Vec<HWND> {
    unsafe extern "system" fn collect(hwnd: HWND, list: LPARAM) -> BOOL {
        // SAFETY: as in `monitor_handles`.
        unsafe { (*(list.0 as *mut Vec<HWND>)).push(hwnd) };
        true.into()
    }
    let mut handles: Vec<HWND> = Vec::new();
    // SAFETY: the callback only runs during the call, with the vector alive.
    let _ = unsafe { EnumWindows(Some(collect), LPARAM((&raw mut handles) as isize)) };
    handles
}

/// Whether a user would recognize this as a window of another application.
fn is_main_window(hwnd: HWND) -> bool {
    // SAFETY: plain queries about a window handle. A window that vanished
    // meanwhile makes them return zero, which reads as "not listed".
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        // The app's own windows: the main window and every overlay.
        let mut process = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut process));
        if process == 0 || process == GetCurrentProcessId() {
            return false;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let extended = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if style & WS_CHILD.0 != 0 {
            return false;
        }
        let app_window = extended & WS_EX_APPWINDOW.0 != 0;
        // Tool windows are palettes and helpers, and the capture system
        // refuses many of them. Owned windows are dialogs of another window.
        if extended & WS_EX_TOOLWINDOW.0 != 0 && !app_window {
            return false;
        }
        let owned = GetWindow(hwnd, GW_OWNER).is_ok_and(|owner| !owner.0.is_null());
        if owned && !app_window {
            return false;
        }
    }
    if window_title(hwnd).is_empty() {
        return false;
    }
    let class = window_class(hwnd);
    !SHELL_CLASSES.contains(&class.as_str())
}

/// Hidden by the system although "visible": windows on another virtual
/// desktop and suspended store apps.
fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    // SAFETY: the out pointer refers to a local of the size passed.
    let _ = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast::<c_void>(),
            size_of::<u32>() as u32,
        )
    };
    cloaked != 0
}

fn describe_window(hwnd: HWND) -> WindowInfo {
    // SAFETY: plain queries about a window handle.
    let minimized = unsafe { IsIconic(hwnd) }.as_bool();
    let path = app_window(hwnd).and_then(process_path);
    let app_name = path
        .as_deref()
        .and_then(|path| Path::new(path).file_stem())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    WindowInfo {
        id: window_id(hwnd),
        title: SensitiveText::new(window_title(hwnd)),
        app_name: SensitiveText::new(app_name),
        app_key: SensitiveText::new(path.unwrap_or_default()),
        bounds: window_bounds(hwnd, minimized),
        minimized,
    }
}

/// The window's rectangle. For a window on screen this is what the user
/// sees, without the invisible resize border the system adds around it. A
/// minimized window is reported as the system gives it.
pub(crate) fn window_bounds(hwnd: HWND, minimized: bool) -> Rect {
    let mut rect = RECT::default();
    // SAFETY: `rect` is valid for the calls and has the size passed.
    unsafe {
        let visible_frame = !minimized
            && DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&raw mut rect).cast::<c_void>(),
                size_of::<RECT>() as u32,
            )
            .is_ok();
        if !visible_frame {
            let _ = GetWindowRect(hwnd, &mut rect);
        }
    }
    rect_of(rect)
}

/// The title of a window. Empty when it has none or no longer exists.
pub(crate) fn window_title(hwnd: HWND) -> String {
    let mut buffer = [0u16; 512];
    // Read from the window manager's own record. `GetWindowTextW` would ask
    // a window of this process by sending it a message, and wait for a
    // thread that may itself be waiting for this call.
    // SAFETY: the buffer is valid for the call, which writes at most its length.
    let length = unsafe { InternalGetWindowText(hwnd, &mut buffer) };
    String::from_utf16_lossy(&buffer[..usize::try_from(length).unwrap_or(0)])
}

pub(crate) fn window_class(hwnd: HWND) -> String {
    let mut buffer = [0u16; 256];
    // SAFETY: as above.
    let length = unsafe { GetClassNameW(hwnd, &mut buffer) };
    String::from_utf16_lossy(&buffer[..usize::try_from(length).unwrap_or(0)])
}

/// The window that belongs to the application itself. The frame of a store
/// app is a window of the system's `ApplicationFrameHost`, the same for all
/// of them; the app is the core window inside it. `None` while the frame has
/// none, as when it is minimized: the frame does not say whose it is, and its
/// own process would make every store app look like the same application.
fn app_window(hwnd: HWND) -> Option<HWND> {
    if window_class(hwnd) != STORE_APP_FRAME_CLASS {
        return Some(hwnd);
    }
    // SAFETY: plain query; the class name is a static string.
    unsafe { FindWindowExW(Some(hwnd), None, w!("Windows.UI.Core.CoreWindow"), None) }
        .ok()
        .filter(|core| !core.0.is_null())
}

/// Full path of the executable that owns the window. `None` when the
/// process cannot be asked, such as one that runs elevated.
pub(crate) fn process_path(hwnd: HWND) -> Option<String> {
    let mut process_id = 0u32;
    // SAFETY: the out pointer refers to a local.
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut process_id)) };
    if process_id == 0 {
        return None;
    }
    // SAFETY: the handle is closed below; the buffer and its length outlive the call.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id).ok()?;
        let mut buffer = [0u16; MAX_PATH as usize * 2];
        let mut length = buffer.len() as u32;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut length,
        );
        let _ = CloseHandle(process);
        result.ok()?;
        Some(String::from_utf16_lossy(
            &buffer[..(length as usize).min(buffer.len())],
        ))
    }
}

/// The interface path of the monitor attached to a display device such as
/// `\\.\DISPLAY1`. It names the physical monitor and its connector, and
/// survives restarts.
fn device_path(display: &[u16; 32]) -> Option<String> {
    let mut device = DISPLAY_DEVICEW {
        cb: size_of::<DISPLAY_DEVICEW>() as u32,
        ..Default::default()
    };
    // SAFETY: `display` is null-terminated by the system and `device` has
    // its size set.
    let found = unsafe {
        EnumDisplayDevicesW(
            PCWSTR(display.as_ptr()),
            0,
            &mut device,
            EDD_GET_DEVICE_INTERFACE_NAME,
        )
    };
    let path = wide_to_string(&device.DeviceID);
    (found.as_bool() && !path.is_empty()).then_some(path)
}

/// "Display 2" for `\\.\DISPLAY2`: the number Windows itself shows for the
/// monitor in its display settings.
fn display_name(device: &str) -> String {
    let digits = device.trim_end_matches(|c: char| !c.is_ascii_digit());
    let start = digits
        .rfind(|c: char| !c.is_ascii_digit())
        .map_or(0, |index| index + 1);
    match &digits[start..] {
        "" => String::from("Display"),
        number => format!("Display {number}"),
    }
}

fn wide_to_string(wide: &[u16]) -> String {
    let length = wide
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..length])
}

pub(crate) fn rect_of(rect: RECT) -> Rect {
    Rect::new(
        rect.left,
        rect.top,
        u32::try_from(rect.right.saturating_sub(rect.left)).unwrap_or(0),
        u32::try_from(rect.bottom.saturating_sub(rect.top)).unwrap_or(0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_names_use_the_systems_number() {
        assert_eq!(display_name(r"\\.\DISPLAY1"), "Display 1");
        assert_eq!(display_name(r"\\.\DISPLAY12"), "Display 12");
        assert_eq!(display_name("WinDisc"), "Display");
        assert_eq!(display_name(""), "Display");
    }

    #[test]
    fn wide_strings_stop_at_the_terminator() {
        let wide: Vec<u16> = "abc\0def".encode_utf16().collect();
        assert_eq!(wide_to_string(&wide), "abc");
        assert_eq!(wide_to_string(&[]), "");
    }

    #[test]
    fn rectangles_never_get_a_negative_size() {
        let rect = RECT {
            left: 10,
            top: 20,
            right: 5,
            bottom: 50,
        };
        assert_eq!(rect_of(rect), Rect::new(10, 20, 0, 30));
    }

    #[test]
    fn the_primary_monitor_is_listed_first() {
        let sources = list();
        let first = sources.monitors.first().expect("a monitor");
        assert!(first.primary);
        assert!(!first.bounds.is_empty());
        assert!(first.scale_percent >= 100);
        assert_eq!(monitor_info(first.id).as_ref(), Some(first));
    }

    #[test]
    fn handles_that_are_nothing_are_not_sources() {
        assert_eq!(monitor_info(0), None);
        assert_eq!(window_info(0), None);
        assert_eq!(window_info(0xFFFF_FFF0), None);
    }
}
