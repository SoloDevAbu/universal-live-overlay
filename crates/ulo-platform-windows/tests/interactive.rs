//! Interactive mode on the real Windows backend: an overlay is sent the
//! mouse messages a real pointer produces, and a window of another process
//! writes down what reaches it.
//!
//! That other process is this test program, started again to run nothing but
//! `helper_window`.
#![cfg(windows)]

mod support;

use std::ffi::c_void;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use support::SourceWindow;
use support::rig::{PATIENCE, Rig, capture_available};
use ulo_core::engine::{CaptureTarget, CreateOverlay, OverlayId, OverlayPatch, OverlayState};
use ulo_core::forward::InputRefusal;
use ulo_core::view::{ContentFit, ViewSpec};
use ulo_core::{Rect, RefreshRate, Size};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{ClientToScreen, CreateSolidBrush, UpdateWindow};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, HWND_TOPMOST, MSG,
    PostMessageW, PostQuitMessage, RegisterClassExW, SW_FORCEMINIMIZE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetCursorPos, SetWindowDisplayAffinity,
    SetWindowPos, ShowWindow, WDA_MONITOR, WDA_NONE, WM_APP, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WNDCLASSEXW, WS_CHILD, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};
use windows::core::w;

const HELPER_VARIABLE: &str = "ULO_TEST_HELPER_WINDOW";
/// Asks the helper to change itself: `wParam` is one of the values below.
const WM_CHANGE: u32 = WM_APP + 1;
const DISABLE: usize = 1;
const ENABLE: usize = 2;
const PROTECT: usize = 3;
const EXPOSE: usize = 4;
const HANG: usize = 5;
const WM_MOUSELEAVE: u32 = 0x02A3;

/// The helper's window on the desktop, and the control inside it, in its
/// client area.
const WINDOW: Rect = Rect::new(60, 60, 480, 360);
const CONTROL: Rect = Rect::new(100, 80, 200, 100);
/// Where the tests put their overlay: beside the helper's window.
const FRAME: Rect = Rect::new(600, 80, 360, 270);

// ------------------------------------------------- the other process

/// Not a test: what the helper process runs.
#[test]
#[ignore = "runs in the helper process only"]
fn helper_window() {
    if std::env::var_os(HELPER_VARIABLE).is_none() {
        return;
    }
    // SAFETY: the class structures and strings outlive the calls, and the
    // message loop runs on the thread that made the windows.
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(None).expect("module handle");
        for (name, color) in [
            (w!("UloHelper.Top"), 0x00c8_9000),
            (w!("UloHelper.Control"), 0x0010_60e0),
        ] {
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_DBLCLKS,
                lpfnWndProc: Some(helper_proc),
                hInstance: instance.into(),
                hbrBackground: CreateSolidBrush(windows::Win32::Foundation::COLORREF(color)),
                lpszClassName: name,
                ..Default::default()
            };
            RegisterClassExW(&class);
        }
        let top = CreateWindowExW(
            Default::default(),
            w!("UloHelper.Top"),
            w!("Input helper"),
            WS_OVERLAPPEDWINDOW,
            WINDOW.x,
            WINDOW.y,
            WINDOW.width as i32,
            WINDOW.height as i32,
            None,
            None,
            Some(instance.into()),
            None,
        )
        .expect("create the helper's window");
        let control = CreateWindowExW(
            Default::default(),
            w!("UloHelper.Control"),
            w!(""),
            WS_CHILD | WS_VISIBLE,
            CONTROL.x,
            CONTROL.y,
            CONTROL.width as i32,
            CONTROL.height as i32,
            Some(top),
            None,
            Some(instance.into()),
            None,
        )
        .expect("create the helper's control");
        let _ = ShowWindow(top, SW_SHOWNOACTIVATE);
        let _ = UpdateWindow(top);
        say(&format!(
            "windows {} {}",
            top.0 as usize, control.0 as usize
        ));
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            DispatchMessageW(&message);
        }
    }
}

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    if writeln!(out, "ulo-helper {line}").is_err() || out.flush().is_err() {
        // Nobody listens any more: the test is over.
        // SAFETY: ends this thread's message loop.
        unsafe { PostQuitMessage(0) };
    }
}

extern "system" fn helper_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if (0x0200..=0x020E).contains(&message) || message == WM_MOUSELEAVE {
        let (x, y) = (
            i32::from(lparam.0 as u16 as i16),
            i32::from((lparam.0 >> 16) as u16 as i16),
        );
        say(&format!(
            "input {} {message} {x} {y} {}",
            hwnd.0 as usize, wparam.0
        ));
        return LRESULT(0);
    }
    if message == WM_CHANGE {
        // SAFETY: plain calls on a window of this thread.
        unsafe {
            match wparam.0 {
                DISABLE | ENABLE => {
                    let _ = EnableWindow(hwnd, wparam.0 == ENABLE);
                }
                PROTECT => SetWindowDisplayAffinity(hwnd, WDA_MONITOR).expect("protect"),
                EXPOSE => SetWindowDisplayAffinity(hwnd, WDA_NONE).expect("expose"),
                HANG => {
                    say("changed");
                    std::thread::sleep(Duration::from_secs(2));
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        say("changed");
        return LRESULT(0);
    }
    // SAFETY: forwarding the unchanged arguments of this message.
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

// ------------------------------------------------- the test's side

/// A mouse message as the helper got it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Got {
    window: usize,
    message: u32,
    x: i32,
    y: i32,
    wparam: usize,
}

enum Said {
    Input(Got),
    Changed,
}

struct Helper {
    process: Child,
    said: Receiver<Said>,
    top: usize,
    control: usize,
}

impl Helper {
    fn start() -> Self {
        let mut process = Command::new(std::env::current_exe().expect("this program"))
            .args(["--exact", "helper_window", "--ignored", "--nocapture"])
            .env(HELPER_VARIABLE, "1")
            .stdout(Stdio::piped())
            .spawn()
            .expect("start the helper");
        let output = BufReader::new(process.stdout.take().expect("the helper's output"));
        let (windows_sender, windows) = mpsc::channel();
        let (sender, said) = mpsc::channel();
        std::thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                // libtest writes on the same lines.
                let Some((_, line)) = line.split_once("ulo-helper ") else {
                    continue;
                };
                let words: Vec<&str> = line.split_whitespace().collect();
                let number = |index: usize| words[index].parse::<i64>().expect("a number");
                let _ = match words[0] {
                    "windows" => windows_sender
                        .send((number(1) as usize, number(2) as usize))
                        .is_ok(),
                    "input" => sender
                        .send(Said::Input(Got {
                            window: number(1) as usize,
                            message: number(2) as u32,
                            x: number(3) as i32,
                            y: number(4) as i32,
                            wparam: number(5) as usize,
                        }))
                        .is_ok(),
                    _ => sender.send(Said::Changed).is_ok(),
                };
            }
        });
        let (top, control) = windows
            .recv_timeout(Duration::from_secs(30))
            .expect("the helper shows its window");
        Self {
            process,
            said,
            top,
            control,
        }
    }

    fn hwnd(&self) -> HWND {
        HWND(self.top as *mut c_void)
    }

    /// Asks the helper to change itself and waits until it has.
    fn change(&self, what: usize) {
        // SAFETY: posting takes any window handle and plain values.
        unsafe { PostMessageW(Some(self.hwnd()), WM_CHANGE, WPARAM(what), LPARAM(0)) }
            .expect("reach the helper");
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            if let Ok(Said::Changed) = self.said.recv_timeout(PATIENCE) {
                return;
            }
        }
        panic!("the helper did not answer");
    }

    /// The next message that is not a move or a leave. Those also come from
    /// the desktop's own pointer.
    fn next_deed(&self, rig: &mut Rig) -> Got {
        self.next(rig, |got| {
            got.message != WM_MOUSEMOVE && got.message != WM_MOUSELEAVE
        })
        .expect("the input reaches the source")
    }

    fn next(&self, rig: &mut Rig, wanted: impl Fn(&Got) -> bool) -> Option<Got> {
        let deadline = Instant::now() + PATIENCE;
        while Instant::now() < deadline {
            rig.pump();
            if let Ok(Said::Input(got)) = self.said.recv_timeout(Duration::from_millis(20))
                && wanted(&got)
            {
                return Some(got);
            }
        }
        None
    }

    /// Makes sure that nothing but moves and leaves arrives for a while.
    fn gets_nothing(&self, rig: &mut Rig) {
        let deadline = Instant::now() + Duration::from_millis(400);
        while Instant::now() < deadline {
            rig.pump();
            if let Ok(Said::Input(got)) = self.said.recv_timeout(Duration::from_millis(20)) {
                assert!(
                    got.message == WM_MOUSEMOVE || got.message == WM_MOUSELEAVE,
                    "unexpected {got:?}"
                );
            }
        }
    }

    /// The middle of the control on the desktop.
    fn control_on_desktop(&self) -> POINT {
        let mut point = POINT {
            x: CONTROL.x + CONTROL.width as i32 / 2,
            y: CONTROL.y + CONTROL.height as i32 / 2,
        };
        // SAFETY: `point` is valid for the call.
        assert!(unsafe { ClientToScreen(self.hwnd(), &mut point) }.as_bool());
        point
    }

    /// The control's area in pixels of the captured window.
    fn control_in_source(&self) -> Rect {
        let mut bounds = RECT::default();
        // SAFETY: `bounds` is valid for the call and has the size passed.
        unsafe {
            DwmGetWindowAttribute(
                self.hwnd(),
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&raw mut bounds).cast::<c_void>(),
                size_of::<RECT>() as u32,
            )
        }
        .expect("the window's place");
        let middle = self.control_on_desktop();
        Rect::new(
            middle.x - CONTROL.width as i32 / 2 - bounds.left,
            middle.y - CONTROL.height as i32 / 2 - bounds.top,
            CONTROL.width,
            CONTROL.height,
        )
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

static DESKTOP: Mutex<()> = Mutex::new(());

/// Takes the desktop for one test, with the real pointer out of the way and
/// everything in physical pixels.
fn desktop() -> MutexGuard<'static, ()> {
    let guard = DESKTOP.lock().unwrap_or_else(PoisonError::into_inner);
    // SAFETY: plain calls.
    unsafe {
        SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        SetCursorPos(20, 740).expect("park the pointer");
    }
    guard
}

fn interactive(on: bool) -> OverlayPatch {
    OverlayPatch {
        interactive: Some(on),
        ..Default::default()
    }
}

/// An interactive overlay at [`FRAME`] of `target`, showing `crop`.
fn overlay(rig: &mut Rig, target: CaptureTarget, crop: Option<Rect>) -> OverlayId {
    let request = CreateOverlay {
        crop,
        frame: Some(FRAME),
        refresh_rate: Some(RefreshRate::Fps60),
        snap: Some(false),
        show_controls: Some(false),
        view: Some(ViewSpec {
            fit: ContentFit::Stretch,
            ..ViewSpec::default()
        }),
        ..CreateOverlay::of(target)
    };
    let id = rig.engine.create_overlay(&request).expect("create").id;
    let info = rig.update(id, interactive(true));
    assert!(info.interactive && info.state == OverlayState::Live);
    id
}

/// Sends an overlay a mouse message for a point of its window.
fn send(rig: &Rig, id: OverlayId, message: u32, at: (i32, i32), wparam: usize) {
    let probe = rig.probe(id);
    let (mut x, mut y) = at;
    if message == WM_MOUSEWHEEL || message == WM_MOUSEHWHEEL {
        x += probe.frame.x;
        y += probe.frame.y;
    }
    let point = (u32::from(y as i16 as u16) << 16) | u32::from(x as i16 as u16);
    // SAFETY: posting takes any window handle and plain values.
    unsafe {
        PostMessageW(
            Some(HWND(probe.native_window as usize as *mut c_void)),
            message,
            WPARAM(wparam),
            LPARAM(point as i32 as isize),
        )
    }
    .expect("post a mouse message");
}

fn click(rig: &Rig, id: OverlayId, at: (i32, i32)) {
    send(rig, id, WM_LBUTTONDOWN, at, 1);
    send(rig, id, WM_LBUTTONUP, at, 0);
}

fn refusal(rig: &mut Rig, id: OverlayId, expected: Option<InputRefusal>) {
    let told = rig.wait_until(
        PATIENCE,
        || {},
        |rig| rig.engine.overlay(id).expect("overlay").input_refused == expected,
    );
    assert!(
        told,
        "expected {expected:?}, got {:?}",
        rig.engine.overlay(id).expect("overlay").input_refused
    );
}

const MIDDLE: (i32, i32) = (FRAME.width as i32 / 2, FRAME.height as i32 / 2);

/// Within the pixel or two that scaling between the overlay and the source
/// can cost.
fn near(got: Got, x: i32, y: i32) -> bool {
    got.x.abs_diff(x) <= 2 && got.y.abs_diff(y) <= 2
}

#[test]
fn clicks_drags_and_scrolling_reach_the_matching_point_of_a_window() {
    if !capture_available() {
        return;
    }
    let _desktop = desktop();
    let helper = Helper::start();
    let mut rig = Rig::new();
    // The overlay shows exactly the control, so its middle is the control's.
    let crop = helper.control_in_source();
    let id = overlay(
        &mut rig,
        CaptureTarget::window(helper.top as u64),
        Some(crop),
    );
    let (middle_x, middle_y) = (CONTROL.width as i32 / 2, CONTROL.height as i32 / 2);

    send(&rig, id, WM_MOUSEMOVE, MIDDLE, 0);
    let moved = helper
        .next(&mut rig, |got| {
            got.message == WM_MOUSEMOVE && got.window == helper.control
        })
        .expect("the control sees the pointer");
    assert!(near(moved, middle_x, middle_y), "{moved:?}");

    // A press, dragged off the overlay, stays with the control.
    send(&rig, id, WM_LBUTTONDOWN, MIDDLE, 1);
    let down = helper.next_deed(&mut rig);
    assert_eq!(
        (down.window, down.message, down.wparam & 1),
        (helper.control, WM_LBUTTONDOWN, 1)
    );
    assert!(near(down, middle_x, middle_y), "{down:?}");
    send(&rig, id, WM_MOUSEMOVE, (-400, MIDDLE.1), 1);
    let dragged = helper
        .next(&mut rig, |got| {
            got.message == WM_MOUSEMOVE && got.wparam & 1 == 1 && got.x < 10
        })
        .expect("the drag is passed on");
    assert_eq!(dragged.window, helper.control);
    assert!(near(dragged, 0, middle_y), "at the edge: {dragged:?}");
    send(&rig, id, WM_LBUTTONUP, (-400, MIDDLE.1), 0);
    let up = helper.next_deed(&mut rig);
    assert_eq!(
        (up.window, up.message, up.wparam & 1),
        (helper.control, WM_LBUTTONUP, 0)
    );
    assert_eq!(rig.probe(id).frame, FRAME, "the overlay did not move");

    // The release of a press can go to another window. The next move tells.
    send(&rig, id, WM_LBUTTONDOWN, MIDDLE, 1);
    assert_eq!(helper.next_deed(&mut rig).message, WM_LBUTTONDOWN);
    send(&rig, id, WM_MOUSEMOVE, (MIDDLE.0 + 2, MIDDLE.1), 0);
    assert_eq!(helper.next_deed(&mut rig).message, WM_LBUTTONUP);

    // With the keys that were held at the time.
    const CONTROL_KEY: usize = 8;
    send(&rig, id, WM_LBUTTONDOWN, MIDDLE, 1 | CONTROL_KEY);
    send(&rig, id, WM_LBUTTONUP, MIDDLE, 0);
    assert_eq!(helper.next_deed(&mut rig).wparam, 1 | CONTROL_KEY);
    assert_eq!(helper.next_deed(&mut rig).wparam, 0);

    // An application that moves its window along with a drag measures from
    // where the window is by then.
    send(&rig, id, WM_LBUTTONDOWN, MIDDLE, 1);
    assert_eq!(helper.next_deed(&mut rig).message, WM_LBUTTONDOWN);
    let place = |by: i32| {
        // SAFETY: a plain call on a live window.
        unsafe {
            SetWindowPos(
                helper.hwnd(),
                None,
                WINDOW.x + by,
                WINDOW.y,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE,
            )
        }
        .expect("move the helper");
    };
    place(30);
    send(&rig, id, WM_LBUTTONUP, MIDDLE, 0);
    let up = helper.next_deed(&mut rig);
    assert_eq!(up.message, WM_LBUTTONUP);
    assert!(near(up, middle_x - 30, middle_y), "{up:?}");
    place(0);

    // The second press of a double click, the other button, the wheel.
    send(&rig, id, WM_LBUTTONDBLCLK, MIDDLE, 1);
    assert_eq!(helper.next_deed(&mut rig).message, WM_LBUTTONDBLCLK);
    send(&rig, id, WM_LBUTTONUP, MIDDLE, 0);
    assert_eq!(helper.next_deed(&mut rig).message, WM_LBUTTONUP);
    send(&rig, id, WM_RBUTTONDOWN, MIDDLE, 2);
    assert_eq!(helper.next_deed(&mut rig).message, WM_RBUTTONDOWN);
    send(&rig, id, WM_RBUTTONUP, MIDDLE, 0);
    assert_eq!(helper.next_deed(&mut rig).message, WM_RBUTTONUP);
    send(
        &rig,
        id,
        WM_MOUSEWHEEL,
        MIDDLE,
        usize::from(-120i16 as u16) << 16,
    );
    let wheel = helper.next_deed(&mut rig);
    let desktop = helper.control_on_desktop();
    assert_eq!(
        (wheel.message, (wheel.wparam >> 16) as u16 as i16),
        (WM_MOUSEWHEEL, -120)
    );
    assert!(near(wheel, desktop.x, desktop.y), "{wheel:?}");
    refusal(&mut rig, id, None);

    // All at once, as when the overlay's thread was busy meanwhile: a double
    // click that ends in a drag. The second press must live until its release.
    let there = (MIDDLE.0 + 40, MIDDLE.1);
    for (message, at, held) in [
        (WM_LBUTTONDOWN, MIDDLE, 1),
        (WM_LBUTTONUP, MIDDLE, 0),
        (WM_LBUTTONDBLCLK, MIDDLE, 1),
        (WM_MOUSEMOVE, there, 1),
        (WM_LBUTTONUP, there, 0),
    ] {
        send(&rig, id, message, at, held);
    }
    for expected in [WM_LBUTTONDOWN, WM_LBUTTONUP, WM_LBUTTONDBLCLK] {
        assert_eq!(helper.next_deed(&mut rig).message, expected);
    }
    let up = helper.next_deed(&mut rig);
    assert_eq!(up.message, WM_LBUTTONUP);
    let moved = 40 * CONTROL.width as i32 / FRAME.width as i32;
    assert!(near(up, middle_x + moved, middle_y), "{up:?}");

    // Magnified four times and looking at the top left corner.
    rig.update(
        id,
        OverlayPatch {
            view: Some(ViewSpec {
                fit: ContentFit::Stretch,
                zoom_percent: 400,
                pan_x: -1000,
                pan_y: -1000,
            }),
            ..Default::default()
        },
    );
    click(&rig, id, MIDDLE);
    let corner = helper.next_deed(&mut rig);
    assert!(near(corner, middle_x / 4, middle_y / 4), "{corner:?}");
}

#[test]
fn a_click_on_an_overlay_of_a_monitor_reaches_the_window_under_every_overlay() {
    if !capture_available() {
        return;
    }
    let _desktop = desktop();
    let helper = Helper::start();
    // SAFETY: a plain call on a live window.
    unsafe {
        SetWindowPos(
            helper.hwnd(),
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        )
    }
    .expect("bring the helper to the front");
    let mut rig = Rig::new();
    let monitor = rig.engine.list_sources().expect("sources").monitors[0].clone();
    let id = overlay(&mut rig, CaptureTarget::monitor(monitor.id), None);
    let at_control = helper.control_on_desktop();
    // In the way: another overlay right on top of the control.
    let cover = Rect::new(at_control.x - 60, at_control.y - 60, 120, 120);
    rig.engine
        .create_overlay(&CreateOverlay {
            frame: Some(cover),
            ..CreateOverlay::of(CaptureTarget::monitor(monitor.id))
        })
        .expect("a second overlay");

    let to_overlay = |at: i32, origin: i32, extent: u32, side: u32| {
        ((at - origin) as i64 * i64::from(side) / i64::from(extent)) as i32
    };
    let bounds = monitor.bounds;
    let spot = (
        to_overlay(at_control.x, bounds.x, bounds.width, FRAME.width),
        to_overlay(at_control.y, bounds.y, bounds.height, FRAME.height),
    );
    click(&rig, id, spot);
    let down = helper.next_deed(&mut rig);
    assert_eq!(
        (down.window, down.message),
        (helper.control, WM_LBUTTONDOWN)
    );
    // One pixel of the overlay is several of the monitor.
    let slack = bounds.width.div_ceil(FRAME.width) + 1;
    assert!(
        down.x.abs_diff(CONTROL.width as i32 / 2) <= slack
            && down.y.abs_diff(CONTROL.height as i32 / 2) <= slack,
        "{down:?}"
    );
    refusal(&mut rig, id, None);
}

#[test]
fn a_source_that_does_not_take_input_is_reported_and_left_alone() {
    if !capture_available() {
        return;
    }
    let _desktop = desktop();
    let helper = Helper::start();
    let mut rig = Rig::new();
    let crop = helper.control_in_source();
    let id = overlay(&mut rig, CaptureTarget::window(helper.top as u64), None);
    let source = rig.engine.overlay(id).expect("overlay").source_size;
    let source = source.expect("a running source");
    let on_overlay = |x: i32, y: i32, source: Size| {
        (
            x * FRAME.width as i32 / source.width as i32,
            y * FRAME.height as i32 / source.height as i32,
        )
    };
    let title_bar = on_overlay(source.width as i32 / 2, 14, source);
    let control = on_overlay(
        crop.x + crop.width as i32 / 2,
        crop.y + crop.height as i32 / 2,
        source,
    );

    click(&rig, id, title_bar);
    refusal(&mut rig, id, Some(InputRefusal::WindowFrame));
    helper.gets_nothing(&mut rig);
    // The next click that works takes the notice back.
    click(&rig, id, control);
    assert_eq!(helper.next_deed(&mut rig).window, helper.control);
    refusal(&mut rig, id, None);
    assert_eq!(helper.next_deed(&mut rig).message, WM_LBUTTONUP);

    // As while the application shows a dialog.
    helper.change(DISABLE);
    click(&rig, id, control);
    refusal(&mut rig, id, Some(InputRefusal::Disabled));
    helper.gets_nothing(&mut rig);
    helper.change(ENABLE);

    helper.change(PROTECT);
    click(&rig, id, control);
    refusal(&mut rig, id, Some(InputRefusal::Protected));
    helper.gets_nothing(&mut rig);
    helper.change(EXPOSE);

    helper.change(HANG);
    click(&rig, id, control);
    refusal(&mut rig, id, Some(InputRefusal::NotResponding));
    // It comes back and has not been sent anything meanwhile.
    std::thread::sleep(Duration::from_secs(2));
    helper.gets_nothing(&mut rig);

    // SAFETY: a plain call on a live window.
    let _ = unsafe { ShowWindow(helper.hwnd(), SW_FORCEMINIMIZE) };
    std::thread::sleep(Duration::from_millis(300));
    click(&rig, id, control);
    refusal(&mut rig, id, Some(InputRefusal::SourceHidden));
    helper.gets_nothing(&mut rig);
}

#[test]
fn only_an_interactive_overlay_passes_input_on() {
    if !capture_available() {
        return;
    }
    let _desktop = desktop();
    let helper = Helper::start();
    let mut rig = Rig::new();
    let crop = helper.control_in_source();
    let id = overlay(
        &mut rig,
        CaptureTarget::window(helper.top as u64),
        Some(crop),
    );

    // Turned off in the middle of a press: the control gets its release.
    send(&rig, id, WM_LBUTTONDOWN, MIDDLE, 1);
    assert_eq!(helper.next_deed(&mut rig).message, WM_LBUTTONDOWN);
    rig.update(id, interactive(false));
    assert_eq!(helper.next_deed(&mut rig).message, WM_LBUTTONUP);
    send(&rig, id, WM_LBUTTONUP, MIDDLE, 0);

    // From then on the overlay is moved as usual.
    send(&rig, id, WM_LBUTTONDOWN, MIDDLE, 1);
    assert!(rig.wait_until(PATIENCE, || {}, |rig| rig.probe(id).dragging));
    send(&rig, id, WM_LBUTTONUP, MIDDLE, 0);
    assert!(rig.wait_until(PATIENCE, || {}, |rig| !rig.probe(id).dragging));
    send(&rig, id, WM_MOUSEWHEEL, MIDDLE, 120 << 16);
    helper.gets_nothing(&mut rig);

    // Frozen: the user cannot see what a click would hit.
    rig.update(
        id,
        OverlayPatch {
            frozen: Some(true),
            ..interactive(true)
        },
    );
    send(&rig, id, WM_LBUTTONDOWN, MIDDLE, 1);
    assert!(rig.wait_until(PATIENCE, || {}, |rig| rig.probe(id).dragging));
    send(&rig, id, WM_LBUTTONUP, MIDDLE, 0);
    helper.gets_nothing(&mut rig);
    rig.update(
        id,
        OverlayPatch {
            frozen: Some(false),
            ..Default::default()
        },
    );

    // The edges resize an interactive overlay like any other.
    send(&rig, id, WM_LBUTTONDOWN, (1, MIDDLE.1), 1);
    assert!(rig.wait_until(PATIENCE, || {}, |rig| rig.probe(id).dragging));
    send(&rig, id, WM_LBUTTONUP, (1, MIDDLE.1), 0);
    helper.gets_nothing(&mut rig);

    // An overlay that is put elsewhere during a press ends it: the pointer
    // is over another part of the source now.
    send(&rig, id, WM_LBUTTONDOWN, MIDDLE, 1);
    assert_eq!(helper.next_deed(&mut rig).message, WM_LBUTTONDOWN);
    let place = Rect::new(FRAME.x + 40, FRAME.y + 30, FRAME.width, FRAME.height);
    rig.update(
        id,
        OverlayPatch {
            frame: Some(place),
            ..Default::default()
        },
    );
    let up = helper.next_deed(&mut rig);
    assert_eq!(up.message, WM_LBUTTONUP);
    let (x, y) = (CONTROL.width as i32 / 2, CONTROL.height as i32 / 2);
    assert!(near(up, x, y), "where it was pressed: {up:?}");
    send(&rig, id, WM_LBUTTONUP, MIDDLE, 0);
    helper.gets_nothing(&mut rig);

    // Closing the overlay releases what is held.
    send(&rig, id, WM_LBUTTONDOWN, MIDDLE, 1);
    assert_eq!(helper.next_deed(&mut rig).message, WM_LBUTTONDOWN);
    rig.engine.close_overlay(id).expect("close");
    assert_eq!(helper.next_deed(&mut rig).message, WM_LBUTTONUP);
}

#[test]
fn the_apps_own_windows_get_no_input() {
    if !capture_available() {
        return;
    }
    let _desktop = desktop();
    let window = SourceWindow::show();
    let mut rig = Rig::new();
    let id = overlay(&mut rig, CaptureTarget::window(window.id()), None);
    click(&rig, id, MIDDLE);
    refusal(&mut rig, id, Some(InputRefusal::OwnWindow));
}
