//! Helpers shared by the integration tests.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use ulo_platform_windows::overlay::pump_messages;
use ulo_platform_windows::{Frame, FrameSource, PlatformError};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateSolidBrush, DeleteObject, FillRect, GetDC, InvalidateRect, ReleaseDC, UpdateWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, MWMO_INPUTAVAILABLE,
    MsgWaitForMultipleObjectsEx, QS_ALLINPUT, RegisterClassExW, SW_SHOWNOACTIVATE, ShowWindow,
    WNDCLASSEXW, WS_OVERLAPPEDWINDOW,
};
use windows::core::{HSTRING, w};

/// The colour the test source window is filled with, as `[red, green, blue]`.
pub const SOURCE_COLOR: [u8; 3] = [30, 144, 200];

/// An ordinary window filled with [`SOURCE_COLOR`], to be captured.
pub struct SourceWindow {
    pub hwnd: HWND,
}

impl SourceWindow {
    pub fn show() -> Self {
        Self::show_titled("Test source")
    }

    pub fn show_titled(title: &str) -> Self {
        let title = HSTRING::from(title);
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
                &title,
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

    /// The window's handle value, as the engine names a window.
    pub fn id(&self) -> u64 {
        self.hwnd.0 as usize as u64
    }

    /// Paints the whole window in `color` (`[red, green, blue]`) right now.
    /// The picture stays until the window is repainted.
    pub fn fill(&self, color: [u8; 3]) {
        let [red, green, blue] = color;
        let color = COLORREF(u32::from(red) | (u32::from(green) << 8) | (u32::from(blue) << 16));
        // SAFETY: the window is live and owned by this thread; the device
        // context and the brush are released before returning.
        unsafe {
            let mut client = RECT::default();
            if GetClientRect(self.hwnd, &mut client).is_err() {
                return;
            }
            let brush = CreateSolidBrush(color);
            let context = GetDC(Some(self.hwnd));
            FillRect(context, &client, brush);
            ReleaseDC(Some(self.hwnd), context);
            let _ = DeleteObject(brush.into());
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

/// Set for a test binary that was started only to own a window.
const CHILD_TITLE: &str = "ULO_TEST_WINDOW_TITLE";

/// A window of another application: this test binary, started once more. The
/// engine never lists windows of its own process.
pub struct OtherApp {
    process: Child,
}

impl OtherApp {
    /// Opens a window with this title. The binary must have an ignored test
    /// `window_of_another_application` that calls [`OtherApp::run`].
    pub fn open(title: &str) -> Self {
        let program = std::env::current_exe().expect("path of the test binary");
        let process = Command::new(program)
            .args(["window_of_another_application", "--exact", "--ignored"])
            .env(CHILD_TITLE, title)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .expect("start the other application");
        Self { process }
    }

    /// What the other process does: shows its window until it is told to stop.
    pub fn run() {
        let Ok(title) = std::env::var(CHILD_TITLE) else {
            return;
        };
        let window = SourceWindow::show_titled(&title);
        let (sender, stop) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // Ends when the test closes the pipe, also by ending itself.
            let _ = std::io::stdin().read(&mut [0u8; 1]);
            let _ = sender.send(());
        });
        while stop.recv_timeout(Duration::from_millis(20)).is_err() {
            window.repaint();
            pump_messages();
        }
        window.close();
    }

    pub fn close(self) {
        drop(self);
    }
}

impl Drop for OtherApp {
    fn drop(&mut self) {
        drop(self.process.stdin.take());
        let _ = self.process.wait();
    }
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

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQueryObject(
        handle: *mut core::ffi::c_void,
        information_class: u32,
        information: *mut core::ffi::c_void,
        length: u32,
        returned_length: *mut u32,
    ) -> i32;
}

/// How many open handles the process has of each kernel object type, such as
/// `Event`, `Thread` or `Section`. A plain handle count cannot tell a leak in
/// this code from a connection the system keeps for itself.
pub fn handle_census() -> BTreeMap<String, u32> {
    const OBJECT_TYPE_INFORMATION: u32 = 2;
    let mut census = BTreeMap::new();
    // u64 elements keep the buffer aligned for the structure the system writes.
    let mut buffer = vec![0u64; 256];
    // Handle values are multiples of four and are handed out from the bottom.
    for value in (4usize..0x1_0000).step_by(4) {
        let mut returned = 0u32;
        // SAFETY: the buffer is valid for its whole length. A value that is
        // not an open handle makes the call fail without side effects.
        let status = unsafe {
            NtQueryObject(
                value as *mut core::ffi::c_void,
                OBJECT_TYPE_INFORMATION,
                buffer.as_mut_ptr().cast(),
                (buffer.len() * size_of::<u64>()) as u32,
                &mut returned,
            )
        };
        if status < 0 {
            continue;
        }
        // SAFETY: on success the buffer starts with a UNICODE_STRING: a byte
        // length, a capacity, padding, then a pointer to UTF-16 text that
        // lies inside the buffer.
        let name = unsafe {
            let length = usize::from(*buffer.as_ptr().cast::<u16>()) / 2;
            let text = *buffer.as_ptr().add(1).cast::<*const u16>();
            String::from_utf16_lossy(std::slice::from_raw_parts(text, length))
        };
        *census.entry(name).or_insert(0) += 1;
    }
    census
}

pub mod rig;
