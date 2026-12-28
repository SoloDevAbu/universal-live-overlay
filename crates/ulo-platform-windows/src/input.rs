//! Interactive mode on Windows: what the pointer does on an overlay, given
//! to the source as window messages.
//!
//! `SendInput` would be the other way. It moves the user's own pointer and
//! reaches whatever is on top at that place, which for a covered window is
//! not the source. A message reaches the source wherever it is, and leaves
//! the pointer and the focus with the user.
//!
//! Nothing here gets around a protection. The system refuses messages to
//! windows of applications with higher rights, and that refusal is passed
//! on. Windows that keep themselves out of captures get no input either.
//! Title bars and frames are left alone: a press there makes the window
//! follow the real pointer, which is somewhere else.
//!
//! Everything runs on the forwarder's own thread (`ulo_core::forward`), as
//! asking a window what is at a point waits for its application.

use std::ffi::c_void;

use ulo_core::engine::{CaptureTarget, OverlayId};
use ulo_core::forward::{
    InputInjector, InputRefusal, InputTarget, PointerButton, PointerInput, SourceInput,
    place_of_pixel,
};
use ulo_core::{Point, Rect, Size};
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_TIMEOUT, GetLastError, HWND, LPARAM, POINT, RECT, SetLastError,
    WIN32_ERROR, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, GetWindowDpiAwarenessContext, PhysicalToLogicalPointForPerMonitorDPI,
    SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, GA_ROOT, GCL_STYLE, GW_CHILD, GW_HWNDNEXT, GWL_EXSTYLE, GetAncestor,
    GetClassLongPtrW, GetWindow, GetWindowDisplayAffinity, GetWindowLongPtrW, GetWindowRect,
    GetWindowThreadProcessId, HTCLIENT, HTTRANSPARENT, IsHungAppWindow, IsIconic, IsWindowVisible,
    PostMessageW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDBLCLK, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCHITTEST, WM_RBUTTONDBLCLK, WM_RBUTTONDOWN,
    WM_RBUTTONUP, WS_EX_LAYERED, WS_EX_TRANSPARENT, WindowFromPoint,
};

use crate::sources;
use crate::window::{WM_MOUSELEAVE, is_overlay_class, use_physical_pixels_on_this_thread};

/// How long an application may take to say what is at a point.
const ANSWER_MS: u32 = 250;
/// How deep a window may be nested in its top window. Far more than any
/// application does; it only keeps a window tree that changes meanwhile
/// from being followed forever.
const MAX_DEPTH: usize = 64;

/// Bits of `wParam` that say what is held during a mouse message.
const MK_LBUTTON: u16 = 0x0001;
const MK_RBUTTON: u16 = 0x0002;
const MK_SHIFT: u16 = 0x0004;
const MK_CONTROL: u16 = 0x0008;
const MK_MBUTTON: u16 = 0x0010;

/// Window classes of the frameworks that read the pointer from the system
/// itself and ignore mouse messages: store apps and WinUI.
const REAL_INPUT_ONLY: [&str; 3] = [
    "Windows.UI.Core.CoreWindow",
    "Windows.UI.Input.InputSite.WindowClass",
    "Microsoft.UI.Content.DesktopChildSiteBridge",
];

/// Programs whose windows ask for passwords, permissions and trust. What
/// they ask is for the user's own hand on the real window. Some of them are
/// shown on a desktop of their own or with higher rights anyway.
const SECURITY_PROMPTS: [&str; 5] = [
    "consent.exe",
    "CredentialUIBroker.exe",
    "LogonUI.exe",
    "smartscreen.exe",
    "SecurityHealthHost.exe",
];

/// Gives input to windows of other applications. Lives on the forwarder's
/// thread.
#[derive(Debug, Default)]
pub(crate) struct WindowInput {
    /// The press a window is in the middle of.
    held: Option<Held>,
    /// Buttons whose press was refused. What belongs to such a press is
    /// dropped until they are up.
    refused: Vec<PointerButton>,
    /// The window that got the last press. Only a second one on the same
    /// window makes a double click.
    last_pressed: Option<HWND>,
    /// The window that was last told of the pointer, to tell it when the
    /// pointer is gone.
    hovered: Option<HWND>,
}

/// The window that took a press. Everything goes to it until the release,
/// wherever the pointer is, as with a real pointer.
#[derive(Debug)]
struct Held {
    overlay: OverlayId,
    window: HWND,
    source: SourcePlace,
    buttons: Vec<PointerButton>,
}

/// Where a source was and how many pixels it had. A press keeps this until its
/// release: an application that moves or resizes its window along with a drag
/// would otherwise take the pointer along too, and go on and on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SourcePlace {
    /// On the screen, in physical pixels.
    bounds: Rect,
    /// In the pixels that inputs are counted in.
    size: Size,
}

impl SourcePlace {
    /// Where the source is right now.
    fn now(target: &InputTarget) -> Result<Self, InputRefusal> {
        let bounds = match target.source {
            CaptureTarget::Window { id } => {
                sources::window_bounds(sources::window_handle(id), false)
            }
            CaptureTarget::Monitor { id } => {
                sources::monitor_info(id)
                    .ok_or(InputRefusal::Failed)?
                    .bounds
            }
        };
        if bounds.is_empty() {
            return Err(InputRefusal::Failed);
        }
        Ok(Self {
            bounds,
            size: target.source_size,
        })
    }

    /// Where a pixel of the source is on the screen.
    fn place(self, at: Point) -> Place {
        let bounds = self.bounds;
        let (x, y) = place_of_pixel(
            at,
            self.size,
            (f64::from(bounds.x), f64::from(bounds.y)),
            (f64::from(bounds.width), f64::from(bounds.height)),
        );
        Place(POINT {
            x: x.floor() as i32,
            y: y.floor() as i32,
        })
    }
}

impl WindowInput {
    /// Prepares the calling thread, which must be the one it is used on.
    pub(crate) fn new() -> Self {
        // Sources are found in physical pixels.
        use_physical_pixels_on_this_thread();
        Self::default()
    }

    /// The window that has the press of an overlay, and where the source was.
    fn held_for(&self, target: &InputTarget) -> Option<(HWND, SourcePlace)> {
        self.held
            .as_ref()
            .filter(|held| held.overlay == target.overlay)
            .map(|held| (held.window, held.source))
    }

    fn buttons(&self) -> &[PointerButton] {
        self.held.as_ref().map_or(&[], |held| &held.buttons)
    }

    fn moved(&mut self, target: &InputTarget, at: Point) -> Result<(), InputRefusal> {
        if !self.refused.is_empty() {
            return Ok(());
        }
        let (window, place) = match self.held_for(target) {
            Some((window, source)) => (window, source.place(at)),
            None => match find(target, at, Purpose::Point) {
                Ok((window, _, place)) => (window, place),
                Err(refusal) => {
                    self.leave();
                    return Err(refusal);
                }
            },
        };
        if self.hovered != Some(window) {
            self.leave();
        }
        self.hovered = Some(window);
        let client = place.in_client(window);
        post(window, WM_MOUSEMOVE, held(target, self.buttons()), client)
    }

    fn pressed(
        &mut self,
        target: &InputTarget,
        at: Point,
        button: PointerButton,
        clicks: u8,
    ) -> Result<(), InputRefusal> {
        let (window, source, place) = match self.held_for(target) {
            Some((window, source)) => (window, source, source.place(at)),
            None => find(target, at, Purpose::Point)?,
        };
        let mut buttons = self.buttons().to_vec();
        buttons.push(button);
        // The count is that of the overlay's window. On an overlay of a
        // monitor the first press may have closed what was here before.
        let double =
            clicks == 2 && self.last_pressed == Some(window) && takes_double_clicks(window);
        let message = match (button, double) {
            (PointerButton::Left, false) => WM_LBUTTONDOWN,
            (PointerButton::Left, true) => WM_LBUTTONDBLCLK,
            (PointerButton::Right, false) => WM_RBUTTONDOWN,
            (PointerButton::Right, true) => WM_RBUTTONDBLCLK,
            (PointerButton::Middle, false) => WM_MBUTTONDOWN,
            (PointerButton::Middle, true) => WM_MBUTTONDBLCLK,
        };
        post(
            window,
            message,
            held(target, &buttons),
            place.in_client(window),
        )?;
        self.hovered = Some(window);
        self.last_pressed = Some(window);
        self.held = Some(Held {
            overlay: target.overlay,
            window,
            source,
            buttons,
        });
        Ok(())
    }

    fn released(
        &mut self,
        target: &InputTarget,
        at: Point,
        button: PointerButton,
    ) -> Result<(), InputRefusal> {
        if let Some(index) = self.refused.iter().position(|refused| *refused == button) {
            self.refused.remove(index);
            return Ok(());
        }
        let Some(mut held) = self
            .held
            .take_if(|held| held.overlay == target.overlay && held.buttons.contains(&button))
        else {
            return Ok(());
        };
        held.buttons.retain(|other| *other != button);
        let message = match button {
            PointerButton::Left => WM_LBUTTONUP,
            PointerButton::Right => WM_RBUTTONUP,
            PointerButton::Middle => WM_MBUTTONUP,
        };
        let (window, source) = (held.window, held.source);
        let keys = self::held(target, &held.buttons);
        if !held.buttons.is_empty() {
            self.held = Some(held);
        }
        let client = source.place(at).in_client(window);
        post(window, message, keys, client)
    }

    fn scrolled(
        &mut self,
        target: &InputTarget,
        at: Point,
        x: i32,
        y: i32,
    ) -> Result<(), InputRefusal> {
        if !self.refused.is_empty() {
            return Ok(());
        }
        let (window, place) = match self.held_for(target) {
            Some((window, source)) => (window, source.place(at)),
            None => {
                let (window, _, place) = find(target, at, Purpose::Scroll)?;
                (window, place)
            }
        };
        // Unlike every other mouse message, these carry a place on the screen.
        let screen = place.for_window(window);
        let keys = held(target, self.buttons());
        for (message, delta) in [(WM_MOUSEWHEEL, y), (WM_MOUSEHWHEEL, x)] {
            if delta == 0 {
                continue;
            }
            let delta = delta.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16 as u16;
            let wparam = (usize::from(delta) << 16) | keys;
            post(window, message, wparam, screen)?;
        }
        Ok(())
    }

    /// Tells the window the pointer was on that it is gone.
    fn leave(&mut self) {
        if let Some(window) = self.hovered.take() {
            // Only a courtesy: a window that is gone needs none.
            let _ = post(window, WM_MOUSELEAVE, 0, POINT::default());
        }
    }
}

impl InputInjector for WindowInput {
    fn inject(&mut self, target: &InputTarget, input: SourceInput) -> Result<(), InputRefusal> {
        match input.input {
            PointerInput::Move => self.moved(target, input.at),
            PointerInput::Down { button, clicks } => self
                .pressed(target, input.at, button, clicks)
                .inspect_err(|_| {
                    self.refused.push(button);
                    self.last_pressed = None;
                }),
            PointerInput::Up { button } => self.released(target, input.at, button),
            PointerInput::Scroll { x, y } => self.scrolled(target, input.at, x, y),
            PointerInput::Leave => {
                self.leave();
                Ok(())
            }
        }
    }
}

/// What an input wants from the window it lands on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    /// The very point: a press or a move.
    Point,
    /// Only a window that scrolls. Its scroll bar and frame do as well.
    Scroll,
}

/// A place on the screen, in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Place(POINT);

impl Place {
    /// The place in the screen coordinates `window` works with. The system
    /// gives a window that does not know about display scaling a screen of
    /// its own, in which the window is not scaled.
    fn for_window(self, window: HWND) -> POINT {
        let mut point = self.0;
        // SAFETY: `point` is valid for the call.
        let converted = unsafe { PhysicalToLogicalPointForPerMonitorDPI(Some(window), &mut point) };
        if converted.as_bool() {
            return point;
        }
        // The system only does it for points on the window. A drag leaves it.
        let physical = rect_in_view(window);
        let logical = {
            let _as_window = DpiOf::window(window);
            rect_in_view(window)
        };
        match (physical, logical) {
            (Some(physical), Some(logical)) => converted_by(physical, logical, self.0),
            _ => self.0,
        }
    }

    /// The place in the client area of `window`, in its own coordinates.
    fn in_client(self, window: HWND) -> POINT {
        let mut point = self.for_window(window);
        let _as_window = DpiOf::window(window);
        // SAFETY: `point` is valid for the call. For a window that is gone
        // it fails, and posting to it will too.
        let _ = unsafe { ScreenToClient(window, &mut point) };
        point
    }
}

/// Where a window is, in the coordinates the calling thread sees.
fn rect_in_view(window: HWND) -> Option<Rect> {
    let mut rect = RECT::default();
    // SAFETY: `rect` is valid for the call.
    unsafe { GetWindowRect(window, &mut rect) }.ok()?;
    let rect = sources::rect_of(rect);
    (!rect.is_empty()).then_some(rect)
}

/// The point that is to `to` what `point` is to `from`, also outside them.
fn converted_by(from: Rect, to: Rect, point: POINT) -> POINT {
    let axis = |at: i32, from: i32, extent: u32, to: i32, new_extent: u32| {
        let along = (i64::from(at) - i64::from(from)) * i64::from(new_extent);
        (i64::from(to) + along.div_euclid(i64::from(extent.max(1)))) as i32
    };
    POINT {
        x: axis(point.x, from.x, from.width, to.x, to.width),
        y: axis(point.y, from.y, from.height, to.y, to.height),
    }
}

/// While it lives, the calling thread sees coordinates the way a window does.
struct DpiOf(DPI_AWARENESS_CONTEXT);

impl DpiOf {
    fn window(window: HWND) -> Self {
        // SAFETY: the first call takes any handle; for a window that is gone
        // it returns null, which the second refuses without a change.
        Self(unsafe { SetThreadDpiAwarenessContext(GetWindowDpiAwarenessContext(window)) })
    }
}

impl Drop for DpiOf {
    fn drop(&mut self) {
        // SAFETY: the context the thread had before.
        unsafe { SetThreadDpiAwarenessContext(self.0) };
    }
}

/// The window that a real pointer at this pixel of the source would reach,
/// if nothing covered the source. Says also where the source is.
fn find(
    target: &InputTarget,
    at: Point,
    purpose: Purpose,
) -> Result<(HWND, SourcePlace, Place), InputRefusal> {
    let named = match target.source {
        CaptureTarget::Window { id } => Some(id),
        CaptureTarget::Monitor { .. } => target.window,
    };
    let top = match named {
        Some(id) => {
            // What was behind a window that closed meanwhile is not what the
            // user clicked.
            let window = sources::window_handle(id);
            if !sources::window_exists(window) {
                return Err(InputRefusal::Failed);
            }
            // SAFETY: plain queries about a window handle.
            if unsafe { IsIconic(window).as_bool() || !IsWindowVisible(window).as_bool() } {
                return Err(InputRefusal::SourceHidden);
            }
            Some(window)
        }
        None => None,
    };
    let source = SourcePlace::now(target)?;
    let place = source.place(at);
    let top = match top {
        Some(window) => window,
        None => top_window_at(place).ok_or(InputRefusal::Failed)?,
    };
    if is_own(top) {
        return Err(InputRefusal::OwnWindow);
    }
    if is_security_prompt(top) {
        return Err(InputRefusal::Protected);
    }
    let mut affinity = WDA_NONE.0;
    // SAFETY: `affinity` is valid for the call; the others take any handle.
    unsafe {
        if GetWindowDisplayAffinity(top, &mut affinity).is_ok() && affinity != WDA_NONE.0 {
            return Err(InputRefusal::Protected);
        }
        if !IsWindowEnabled(top).as_bool() {
            return Err(InputRefusal::Disabled);
        }
        if IsHungAppWindow(top).as_bool() {
            return Err(InputRefusal::NotResponding);
        }
    }
    let window = deepest(top, place, purpose)?;
    let class = sources::window_class(window);
    if REAL_INPUT_ONLY.contains(&class.as_str()) {
        return Err(InputRefusal::NotAccepted);
    }
    Ok((window, source, place))
}

/// The window a press or a scroll on an overlay of a monitor is for, looked
/// up while the user does it: by the time the input is handed over, an
/// earlier one may have closed that window. Asks no other application.
pub(crate) fn window_hit(target: &InputTarget, at: Point) -> Option<u64> {
    let CaptureTarget::Monitor { .. } = target.source else {
        return None;
    };
    let source = SourcePlace::now(target).ok()?;
    top_window_at(source.place(at)).map(sources::window_id)
}

/// The topmost window at a place of the desktop that the user sees in an
/// overlay of the monitor: neither an overlay nor its shadow, nor a window
/// that is not in the picture.
fn top_window_at(place: Place) -> Option<HWND> {
    // A window drawn with transparent parts lets the mouse through there,
    // which only the system knows. What it answers is of no use where one of
    // the app's own overlays is on top.
    // SAFETY: plain queries about a point and a window handle.
    let hit = unsafe { GetAncestor(WindowFromPoint(place.0), GA_ROOT) };
    let hit = (!hit.is_invalid() && !is_overlay(hit)).then_some(hit);
    sources::window_handles().into_iter().find(|window| {
        // SAFETY: plain queries about a window handle. A window that
        // vanished meanwhile is not visible.
        unsafe {
            if !IsWindowVisible(*window).as_bool() || IsIconic(*window).as_bool() {
                return false;
            }
            // The mouse passes through windows with both styles. One of them
            // alone is about how a window is painted.
            let passes = (WS_EX_LAYERED | WS_EX_TRANSPARENT).0;
            let style = GetWindowLongPtrW(*window, GWL_EXSTYLE) as u32;
            if style & passes == passes {
                return false;
            }
            // The system does not name a disabled window either, but that
            // one is really in the way.
            if style & WS_EX_LAYERED.0 != 0
                && hit.is_some_and(|hit| hit != *window)
                && IsWindowEnabled(*window).as_bool()
            {
                return false;
            }
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(
                *window,
                DWMWA_CLOAKED,
                (&raw mut cloaked).cast::<c_void>(),
                size_of::<u32>() as u32,
            );
            if cloaked != 0 {
                return false;
            }
            let mut affinity = WDA_NONE.0;
            if GetWindowDisplayAffinity(*window, &mut affinity).is_ok()
                && affinity == WDA_EXCLUDEFROMCAPTURE.0
            {
                return false;
            }
        }
        contains(sources::window_bounds(*window, false), place.0) && !is_overlay(*window)
    })
}

/// Whether a window is one of the app's overlays or their shadows.
fn is_overlay(window: HWND) -> bool {
    is_own(window) && is_overlay_class(&sources::window_class(window))
}

/// Whether a window belongs to a program that asks for passwords,
/// permissions and trust.
fn is_security_prompt(window: HWND) -> bool {
    // The path of a program with higher rights can be read too. What has
    // none here is left to the system, which lets no message through to it.
    sources::process_path(window).is_some_and(|path| {
        let name = path.rsplit('\\').next().unwrap_or_default();
        SECURITY_PROMPTS
            .iter()
            .any(|prompt| prompt.eq_ignore_ascii_case(name))
    })
}

fn is_own(window: HWND) -> bool {
    let mut process = 0u32;
    // SAFETY: `process` is valid for the call; the other takes nothing.
    unsafe {
        GetWindowThreadProcessId(window, Some(&mut process));
        process == GetCurrentProcessId()
    }
}

/// The window inside `top` that takes the pointer at `place`: the innermost
/// one that does not let it through.
fn deepest(top: HWND, place: Place, purpose: Purpose) -> Result<HWND, InputRefusal> {
    let point = place.for_window(top);
    // From here on in the coordinates of the window and its children.
    let _as_window = DpiOf::window(top);
    let mut window = top;
    let mut hit = hit_test(top, point)?;
    'inside: for _ in 0..MAX_DEPTH {
        if hit != HTCLIENT as i32 {
            break;
        }
        // SAFETY: plain queries; a window that is gone has no children.
        let mut child = unsafe { GetWindow(window, GW_CHILD) };
        while let Ok(candidate) = child {
            if may_take_pointer(candidate, point) {
                let inside = hit_test(candidate, point)?;
                if inside != HTTRANSPARENT {
                    (window, hit) = (candidate, inside);
                    continue 'inside;
                }
            }
            // SAFETY: as above.
            child = unsafe { GetWindow(candidate, GW_HWNDNEXT) };
        }
        break;
    }
    match purpose {
        Purpose::Point if hit != HTCLIENT as i32 => Err(InputRefusal::WindowFrame),
        _ => Ok(window),
    }
}

/// Whether a child window is one the pointer at `point` could reach.
fn may_take_pointer(window: HWND, point: POINT) -> bool {
    let mut rect = RECT::default();
    // SAFETY: plain queries about a window handle; `rect` is valid.
    let reachable = unsafe {
        IsWindowVisible(window).as_bool()
            && IsWindowEnabled(window).as_bool()
            && GetWindowRect(window, &mut rect).is_ok()
    };
    reachable && contains(sources::rect_of(rect), point)
}

/// Asks a window what it has at a point of its screen.
fn hit_test(window: HWND, point: POINT) -> Result<i32, InputRefusal> {
    let mut answer = 0usize;
    // SAFETY: `answer` is valid for the call, which returns after at most
    // the timeout. The message carries plain values.
    let answered = unsafe {
        SetLastError(WIN32_ERROR(0));
        SendMessageTimeoutW(
            window,
            WM_NCHITTEST,
            WPARAM(0),
            packed(point),
            SMTO_ABORTIFHUNG,
            ANSWER_MS,
            Some(&mut answer),
        )
    };
    if answered.0 != 0 {
        return Ok(answer as i32);
    }
    // SAFETY: reads the calling thread's last error.
    match unsafe { GetLastError() } {
        ERROR_ACCESS_DENIED => Err(InputRefusal::Elevated),
        ERROR_TIMEOUT => Err(InputRefusal::NotResponding),
        // It closed meanwhile, or hung long enough for the system to give
        // up on it, which sets no error.
        _ if sources::window_exists(window) => Err(InputRefusal::NotResponding),
        _ => Err(InputRefusal::Failed),
    }
}

fn takes_double_clicks(window: HWND) -> bool {
    // SAFETY: a plain query about a window handle.
    let style = unsafe { GetClassLongPtrW(window, GCL_STYLE) } as u32;
    style & CS_DBLCLKS.0 != 0
}

fn post(window: HWND, message: u32, wparam: usize, at: POINT) -> Result<(), InputRefusal> {
    // SAFETY: posting takes any window handle; the message carries plain values.
    unsafe { PostMessageW(Some(window), message, WPARAM(wparam), packed(at)) }.map_err(|error| {
        if error.code() == ERROR_ACCESS_DENIED.to_hresult() {
            InputRefusal::Elevated
        } else {
            InputRefusal::Failed
        }
    })
}

/// A point the way mouse messages carry it: two signed 16-bit halves.
fn packed(point: POINT) -> LPARAM {
    let half = |value: i32| -> u32 {
        u32::from(value.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16 as u16)
    };
    LPARAM(((half(point.y) << 16) | half(point.x)) as i32 as isize)
}

/// What a mouse message says is held: the buttons of this press, and the
/// keys the user held with it.
fn held(target: &InputTarget, buttons: &[PointerButton]) -> usize {
    let mut keys = target.keys as u16;
    for button in buttons {
        keys |= bit_of(*button);
    }
    usize::from(keys)
}

/// The keys among what a mouse message says is held, for
/// [`InputTarget::keys`].
pub(crate) fn keys_in(named: u16) -> u64 {
    u64::from(named & (MK_SHIFT | MK_CONTROL))
}

/// Whether a mouse message says that a button is held.
pub(crate) fn holds(named: u16, button: PointerButton) -> bool {
    named & bit_of(button) != 0
}

fn bit_of(button: PointerButton) -> u16 {
    match button {
        PointerButton::Left => MK_LBUTTON,
        PointerButton::Right => MK_RBUTTON,
        PointerButton::Middle => MK_MBUTTON,
    }
}

fn contains(rect: Rect, point: POINT) -> bool {
    rect.contains(Point {
        x: point.x,
        y: point.y,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_is_packed_as_two_signed_halves() {
        assert_eq!(packed(POINT { x: 3, y: 5 }).0, 0x0005_0003);
        assert_eq!(packed(POINT { x: -1, y: 2 }).0, 0x0002_FFFF);
        assert_eq!(packed(POINT { x: 1, y: -2 }).0 as u32, 0xFFFE_0001);
    }

    #[test]
    fn a_press_keeps_the_place_and_the_scale_of_its_source() {
        let source = SourcePlace {
            bounds: Rect::new(100, 50, 800, 600),
            size: Size::new(800, 600),
        };
        assert_eq!(
            source.place(Point { x: 0, y: 0 }).0,
            POINT { x: 100, y: 50 }
        );
        // The source has grown meanwhile: its pixels go on beyond the size
        // it had.
        assert_eq!(
            source.place(Point { x: 900, y: 10 }).0,
            POINT { x: 1000, y: 60 }
        );
    }

    #[test]
    fn a_point_beside_a_scaled_window_is_converted_too() {
        // As on a monitor of 150 %.
        let physical = Rect::new(300, 600, 1200, 900);
        let logical = Rect::new(200, 400, 800, 600);
        let converted = |x, y| converted_by(physical, logical, POINT { x, y });
        assert_eq!(converted(300, 600), POINT { x: 200, y: 400 });
        assert_eq!(converted(450, 510), POINT { x: 300, y: 340 });
        assert_eq!(converted(1800, 1500), POINT { x: 1200, y: 1000 });
    }

    #[test]
    fn a_click_for_a_window_that_closed_goes_to_no_other() {
        let monitor = sources::list().monitors[0].clone();
        let mut target = InputTarget {
            overlay: OverlayId(1),
            source: CaptureTarget::monitor(monitor.id),
            source_size: monitor.bounds.size(),
            keys: 0,
            // Never a window: handles are even.
            window: Some(1),
            drift: Size::new(24, 24),
        };
        let at = Point { x: 5, y: 5 };
        let gone = find(&target, at, Purpose::Point).err();
        assert_eq!(gone, Some(InputRefusal::Failed));
        // The desktop itself is always there.
        target.window = window_hit(&target, at);
        assert!(target.window.is_some());
    }

    #[test]
    fn the_buttons_and_keys_of_a_press_are_named_in_its_messages() {
        let named = |keys: u16, buttons: &[PointerButton]| {
            let target = InputTarget {
                overlay: OverlayId(1),
                source: CaptureTarget::window(1),
                source_size: Size::new(1, 1),
                keys: u64::from(keys),
                window: None,
                drift: Size::new(24, 24),
            };
            held(&target, buttons) as u16
        };
        assert_eq!(named(0, &[]), 0);
        assert_eq!(
            named(MK_CONTROL, &[PointerButton::Left]),
            MK_LBUTTON | MK_CONTROL
        );
        assert_eq!(
            named(0, &[PointerButton::Right, PointerButton::Middle]),
            MK_RBUTTON | MK_MBUTTON
        );
    }
}
