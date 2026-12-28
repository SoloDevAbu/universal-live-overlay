//! Interactive mode: gives what the pointer does on an overlay to the
//! window its source shows.
//!
//! Every input becomes a mouse event that is posted to the one process that
//! owns the window (`CGEventPostToPid`). The user's own pointer stays where
//! it is, no window changes its place and no application comes to the front.
//! That needs the permission macOS calls Accessibility; without it nothing
//! is posted and the user is told.
//!
//! An event posted to a process does not pass the window server, which is
//! what gives a real one its window and its place in that window. AppKit
//! drops a mouse event without a window. So the events are made as
//! `NSEvent`s, which name both, and not with `CGEventCreateMouseEvent`.
//!
//! A view decides itself whether it takes a click while its application is
//! not in front (`acceptsFirstMouse`); one that does not loses the click, as
//! it would lose the first one of a real mouse. Scrolling always arrives.
//!
//! Only public interfaces are used, and nothing is done to get past an
//! application that takes no input this way, such as one that insists on
//! being in front. Windows that ask for a password or a permission, and
//! windows that keep their content from other applications, get no input.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType, NSWindow};
use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{
    CGDisplayBounds, CGEvent, CGEventField, CGEventFlags, CGEventType, CGMainDisplayID,
    CGPreflightPostEventAccess, CGRequestPostEventAccess,
};
use ulo_core::Size;
use ulo_core::engine::{CaptureTarget, OverlayId};
use ulo_core::forward::{
    InputInjector, InputRefusal, InputTarget, PointerButton, PointerInput, SourceInput,
    place_of_pixel,
};

use crate::desktop::{self, Desktop, PointRect, WindowRecord};
use crate::frame::host_time_now;
use crate::hub::lock;

/// How long the windows under a hovering pointer are taken for unchanged. A
/// press looks afresh.
const HOVER_MAX_AGE: Duration = Duration::from_millis(200);

/// The layer of the menus applications open.
const MENU_LAYER: i64 = 101;

/// How many of the app's own windows may lie over each other at a point.
const MAX_OWN_WINDOWS: usize = 64;

/// How many pixels of scrolling the system takes for one line.
const PIXELS_PER_LINE: i64 = 10;

/// From this layer up the system has its own: the Dock, the menu bar,
/// notifications.
const SYSTEM_LAYERS: i64 = 20;

/// Programs whose windows ask for passwords, permissions and trust. What
/// they ask is for the user's own hand on the real window.
const SECURITY_PROMPTS: [&str; 9] = [
    "SecurityAgent",
    "loginwindow",
    "ScreenSaverEngine",
    "coreauthd",
    "coreautha",
    "LocalAuthenticationRemoteService",
    "UserNotificationCenter",
    "universalAccessAuthWarn",
    "CoreServicesUIAgent",
];

// The function is not in the bindings of the frameworks used here.
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
}

/// Whether macOS lets the app send events to other applications. Never
/// shows a prompt.
pub(crate) fn has_permission() -> bool {
    // SAFETY: takes nothing and may be called at any time from any thread.
    CGPreflightPostEventAccess() || unsafe { AXIsProcessTrusted() } != 0
}

/// Has macOS ask the user for the permission, once; after that the user
/// finds the app in the list in System Settings.
pub(crate) fn request_permission() {
    CGRequestPostEventAccess();
}

/// The keys an event names, for [`InputTarget::keys`]. Option is the
/// overlay's own key and does not count. The bits are those of
/// [`CGEventFlags`].
pub(crate) fn keys_of(flags: NSEventModifierFlags) -> u64 {
    let keys = flags & NSEventModifierFlags::DeviceIndependentFlagsMask;
    (keys & !NSEventModifierFlags::Option).0 as u64
}

/// The window a real click at a point of a display would reach if none of
/// the app's own were there, which are not in the picture. Only the system
/// knows which windows let the mouse through.
pub(crate) fn window_hit(
    target: &InputTarget,
    at: ulo_core::Point,
    mtm: MainThreadMarker,
) -> Option<u64> {
    let CaptureTarget::Monitor { id } = target.source else {
        return None;
    };
    let display = CGDisplayBounds(u32::try_from(id).ok()?);
    if display.size.width <= 0.0 {
        return None;
    }
    let (x, y) = target.place(
        at,
        (display.origin.x, display.origin.y),
        (display.size.width, display.size.height),
    );
    // AppKit counts from the bottom of the main display.
    let place = CGPoint::new(x, CGDisplayBounds(CGMainDisplayID()).size.height - y);
    let mut below = 0;
    for _ in 0..MAX_OWN_WINDOWS {
        below = NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(place, below, mtm);
        let window = u32::try_from(below).ok().filter(|window| *window != 0)?;
        if desktop::window_record(window)?.process != std::process::id() as i32 {
            return Some(u64::from(window));
        }
    }
    None
}

/// The system as the injector needs it, so that tests can stand in for it.
pub(crate) trait InputSystem {
    fn is_permitted(&mut self) -> bool;
    fn window(&mut self, id: u32) -> Option<WindowRecord>;
    /// Front to back.
    fn windows_on_screen(&mut self) -> Vec<WindowRecord>;
    /// Position and size of a display in global points.
    fn display(&mut self, id: u32) -> Option<PointRect>;
    /// Whether a process shows password and permission prompts.
    fn is_security_prompt(&mut self, process: i32) -> bool;
    /// Whether a process is the Dock.
    fn is_dock(&mut self, process: i32) -> bool;
    fn post(&mut self, process: i32, event: &CGEvent);
}

/// The real system.
#[derive(Debug, Default)]
pub(crate) struct WindowServer;

impl InputSystem for WindowServer {
    fn is_permitted(&mut self) -> bool {
        has_permission()
    }

    fn window(&mut self, id: u32) -> Option<WindowRecord> {
        desktop::window_record(id)
    }

    fn windows_on_screen(&mut self) -> Vec<WindowRecord> {
        desktop::windows_on_screen()
    }

    fn display(&mut self, id: u32) -> Option<PointRect> {
        Desktop::current().display(id).map(|display| display.points)
    }

    fn is_security_prompt(&mut self, process: i32) -> bool {
        // A process that cannot be named is not trusted to be harmless.
        program_name(process).is_none_or(|name| SECURITY_PROMPTS.contains(&name.as_str()))
    }

    fn is_dock(&mut self, process: i32) -> bool {
        program_name(process).is_some_and(|name| name == "Dock")
    }

    fn post(&mut self, process: i32, event: &CGEvent) {
        CGEvent::post_to_pid(process, Some(event));
    }
}

/// The file name of the program a process runs.
fn program_name(process: i32) -> Option<String> {
    let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is as large as stated.
    let length =
        unsafe { libc::proc_pidpath(process, path.as_mut_ptr().cast(), path.len() as u32) };
    let path = path.get(..usize::try_from(length).ok().filter(|length| *length > 0)?)?;
    let name = path.rsplit(|byte| *byte == b'/').next()?;
    Some(String::from_utf8_lossy(name).into_owned())
}

/// Where an input goes.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Receiver {
    process: i32,
    window: u32,
    /// Where the source is, in global points: the window or the display.
    source: PointRect,
    /// How many pixels the source had there.
    source_size: Size,
    /// The top left corner of the window, in global points.
    origin: (f64, f64),
}

impl Receiver {
    /// Where an input is in global points.
    fn place(&self, input: SourceInput) -> (f64, f64) {
        place(input, self.source, self.source_size)
    }
}

/// A press the source is in the middle of.
#[derive(Debug, Clone, Copy)]
struct Press {
    button: PointerButton,
    clicks: u8,
    /// Ties the press to its drags and its release.
    number: isize,
    /// Everything until the release goes where the press went. The place of
    /// the source is kept with it: a source the user moves or resizes by
    /// dragging would otherwise run away from the pointer. `None` for a press that
    /// was refused: what belongs to it goes nowhere.
    receiver: Option<Receiver>,
}

/// The windows seen last, for a pointer that only hovers.
#[derive(Debug, Clone, Copy)]
struct Hovered {
    source: CaptureTarget,
    looked: Instant,
    receiver: Receiver,
    /// The window itself, which on a display is only a part of the source.
    bounds: PointRect,
}

pub(crate) struct EventInput<S> {
    system: S,
    own_process: i32,
    presses: HashMap<OverlayId, Vec<Press>>,
    hovered: Option<Hovered>,
    next_number: isize,
    last_position: Option<(f64, f64)>,
    /// The window that got the last press, and how many presses in a row had
    /// gone elsewhere before it: only those on one window belong together.
    in_a_row: Option<(u32, u8)>,
}

impl EventInput<WindowServer> {
    pub(crate) fn new() -> Self {
        Self::with_system(WindowServer)
    }
}

impl<S: InputSystem> EventInput<S> {
    pub(crate) fn with_system(system: S) -> Self {
        Self {
            system,
            own_process: std::process::id() as i32,
            presses: HashMap::new(),
            hovered: None,
            next_number: 1,
            last_position: None,
            in_a_row: None,
        }
    }

    /// The window that gets an input at a point of the source, looked up now.
    fn find(&mut self, target: &InputTarget, input: SourceInput) -> Result<Hovered, InputRefusal> {
        let (window, source) = match target.source {
            CaptureTarget::Window { id } => {
                let window = u32::try_from(id)
                    .ok()
                    .and_then(|id| self.system.window(id))
                    .ok_or(InputRefusal::Failed)?;
                if window.process == self.own_process {
                    return Err(InputRefusal::OwnWindow);
                }
                if !window.on_screen {
                    return Err(InputRefusal::SourceHidden);
                }
                (window, window.bounds)
            }
            CaptureTarget::Monitor { id } => {
                let display = u32::try_from(id)
                    .ok()
                    .and_then(|id| self.system.display(id))
                    .ok_or(InputRefusal::Failed)?;
                let window = match target.window {
                    Some(window) => u32::try_from(window)
                        .ok()
                        .and_then(|window| self.system.window(window))
                        // It closed meanwhile. What was behind it is not
                        // what the user clicked.
                        .ok_or(InputRefusal::Failed)?,
                    None => self.window_at(place(input, display, target.source_size), display)?,
                };
                if !takes_input(&window) {
                    return Err(InputRefusal::NotAccepted);
                }
                (window, display)
            }
        };
        if !window.shared || self.system.is_security_prompt(window.process) {
            return Err(InputRefusal::Protected);
        }
        Ok(Hovered {
            source: target.source,
            looked: Instant::now(),
            receiver: Receiver {
                process: window.process,
                window: window.id,
                source,
                source_size: target.source_size,
                origin: (window.bounds.x, window.bounds.y),
            },
            bounds: window.bounds,
        })
    }

    /// The window a display shows at a point, in global points.
    fn window_at(
        &mut self,
        at: (f64, f64),
        display: PointRect,
    ) -> Result<WindowRecord, InputRefusal> {
        for window in self.system.windows_on_screen() {
            // The app's own windows are not in the picture of a display, so
            // the user means what is behind them.
            if window.process == self.own_process || !window.visible || !window.bounds.contains(at)
            {
                continue;
            }
            // The Dock keeps a clear window over the whole display. Any other
            // one up there is really in the way, such as a screen that an
            // application shows a presentation on.
            if window.layer >= SYSTEM_LAYERS
                && covers(window.bounds, display)
                && self.system.is_dock(window.process)
            {
                continue;
            }
            return Ok(window);
        }
        Err(InputRefusal::NotAccepted)
    }

    /// Like [`Self::find`], from what was seen a moment ago if it holds.
    fn find_hovered(
        &mut self,
        target: &InputTarget,
        input: SourceInput,
    ) -> Result<Receiver, InputRefusal> {
        if let Some(hovered) = &self.hovered
            && hovered.source == target.source
            && hovered.looked.elapsed() < HOVER_MAX_AGE
            && hovered.bounds.contains(hovered.receiver.place(input))
        {
            return Ok(hovered.receiver);
        }
        if !self.system.is_permitted() {
            return Err(InputRefusal::PermissionMissing);
        }
        let found = self.find(target, input)?;
        self.hovered = Some(found);
        Ok(found.receiver)
    }

    /// The press that was first of those the source is in the middle of.
    fn pressed(&self, target: &InputTarget) -> Option<Press> {
        self.presses.get(&target.overlay)?.first().copied()
    }

    fn down(
        &mut self,
        target: &InputTarget,
        input: SourceInput,
        button: PointerButton,
        clicks: u8,
    ) -> Result<(), InputRefusal> {
        // A press while another button is held belongs where that one went.
        let receiver = match self.pressed(target).and_then(|press| press.receiver) {
            Some(receiver) => Ok(receiver),
            None if !self.system.is_permitted() => Err(InputRefusal::PermissionMissing),
            None => self.find(target, input).map(|found| {
                self.hovered = Some(found);
                found.receiver
            }),
        };
        let clicks = clicks.max(1);
        let earlier = match (receiver, self.in_a_row) {
            (Ok(receiver), Some((window, earlier))) if window == receiver.window => {
                earlier.min(clicks - 1)
            }
            _ => clicks - 1,
        };
        self.in_a_row = receiver.ok().map(|receiver| (receiver.window, earlier));
        let press = Press {
            button,
            clicks: clicks - earlier,
            number: self.next_number,
            receiver: receiver.ok(),
        };
        self.next_number += 1;
        self.presses.entry(target.overlay).or_default().push(press);
        let receiver = receiver?;
        let kind = match button {
            PointerButton::Left => NSEventType::LeftMouseDown,
            PointerButton::Right => NSEventType::RightMouseDown,
            PointerButton::Middle => NSEventType::OtherMouseDown,
        };
        let posted = self.mouse(target, input, receiver, kind, Some(press));
        if posted.is_err()
            && let Some(press) = self
                .presses
                .get_mut(&target.overlay)
                .and_then(|presses| presses.last_mut())
        {
            // What belongs to a press that never came goes nowhere either.
            press.receiver = None;
        }
        posted
    }

    fn up(
        &mut self,
        target: &InputTarget,
        input: SourceInput,
        button: PointerButton,
    ) -> Result<(), InputRefusal> {
        let Some(presses) = self.presses.get_mut(&target.overlay) else {
            return Ok(());
        };
        let Some(index) = presses.iter().position(|press| press.button == button) else {
            return Ok(());
        };
        let press = presses.remove(index);
        if presses.is_empty() {
            self.presses.remove(&target.overlay);
        }
        let Some(receiver) = press.receiver else {
            return Ok(());
        };
        let kind = match button {
            PointerButton::Left => NSEventType::LeftMouseUp,
            PointerButton::Right => NSEventType::RightMouseUp,
            PointerButton::Middle => NSEventType::OtherMouseUp,
        };
        self.mouse(target, input, receiver, kind, Some(press))
    }

    fn moved(&mut self, target: &InputTarget, input: SourceInput) -> Result<(), InputRefusal> {
        let Some(press) = self.pressed(target) else {
            let receiver = self.find_hovered(target, input)?;
            return self.mouse(target, input, receiver, NSEventType::MouseMoved, None);
        };
        let Some(receiver) = press.receiver else {
            return Ok(());
        };
        let kind = match press.button {
            PointerButton::Left => NSEventType::LeftMouseDragged,
            PointerButton::Right => NSEventType::RightMouseDragged,
            PointerButton::Middle => NSEventType::OtherMouseDragged,
        };
        self.mouse(target, input, receiver, kind, Some(press))
    }

    fn mouse(
        &mut self,
        target: &InputTarget,
        input: SourceInput,
        mut receiver: Receiver,
        kind: NSEventType,
        press: Option<Press>,
    ) -> Result<(), InputRefusal> {
        let at = receiver.place(input);
        // An application that moves its window along with a drag measures
        // from where the window is by now.
        if press.is_some()
            && !matches!(input.input, PointerInput::Down { .. })
            && let Some(window) = self.system.window(receiver.window)
        {
            receiver.origin = (window.bounds.x, window.bounds.y);
        }
        let event = event_in_window(kind, at, receiver, press).ok_or(InputRefusal::Failed)?;
        let button = match press.map(|press| press.button) {
            None | Some(PointerButton::Left) => 0,
            Some(PointerButton::Right) => 1,
            Some(PointerButton::Middle) => 2,
        };
        set(&event, CGEventField::MouseEventButtonNumber, button);
        if let Some(last) = self.last_position
            && !matches!(input.input, PointerInput::Down { .. })
        {
            let (x, y) = ((at.0 - last.0).round(), (at.1 - last.1).round());
            set(&event, CGEventField::MouseEventDeltaX, x as i64);
            set(&event, CGEventField::MouseEventDeltaY, y as i64);
        }
        self.last_position = Some(at);
        self.post(target, &event, receiver);
        Ok(())
    }

    fn scroll(
        &mut self,
        target: &InputTarget,
        input: SourceInput,
        x: i32,
        y: i32,
    ) -> Result<(), InputRefusal> {
        // Looked up afresh like a press: on a display another window can be
        // in front at this point than where the pointer was a moment ago.
        let receiver = match self.pressed(target).and_then(|press| press.receiver) {
            Some(receiver) => receiver,
            None if !self.system.is_permitted() => return Err(InputRefusal::PermissionMissing),
            None => {
                let found = self.find(target, input)?;
                self.hovered = Some(found);
                found.receiver
            }
        };
        let at = receiver.place(input);
        // There is no way to make a scroll event for a window. One that says
        // where it happened in a window can be turned into one.
        let event = event_in_window(NSEventType::MouseMoved, at, receiver, None)
            .ok_or(InputRefusal::Failed)?;
        CGEvent::set_type(Some(&event), CGEventType::ScrollWheel);
        set(&event, CGEventField::ScrollWheelEventIsContinuous, 1);
        // Every distance is written, also a zero: what the event was made
        // from had other values in the same places.
        for (points, fixed, lines, distance) in [
            (
                CGEventField::ScrollWheelEventPointDeltaAxis1,
                CGEventField::ScrollWheelEventFixedPtDeltaAxis1,
                CGEventField::ScrollWheelEventDeltaAxis1,
                y,
            ),
            (
                CGEventField::ScrollWheelEventPointDeltaAxis2,
                CGEventField::ScrollWheelEventFixedPtDeltaAxis2,
                CGEventField::ScrollWheelEventDeltaAxis2,
                x,
            ),
            (
                CGEventField::ScrollWheelEventPointDeltaAxis3,
                CGEventField::ScrollWheelEventFixedPtDeltaAxis3,
                CGEventField::ScrollWheelEventDeltaAxis3,
                0,
            ),
        ] {
            let distance = i64::from(distance);
            set(&event, lines, distance / PIXELS_PER_LINE);
            set(&event, fixed, distance * 65536 / PIXELS_PER_LINE);
            set(&event, points, distance);
        }
        self.post(target, &event, receiver);
        Ok(())
    }

    fn post(&mut self, target: &InputTarget, event: &CGEvent, receiver: Receiver) {
        for field in [
            CGEventField::MouseEventWindowUnderMousePointer,
            CGEventField::MouseEventWindowUnderMousePointerThatCanHandleThisEvent,
        ] {
            set(event, field, i64::from(receiver.window));
        }
        // Shift, Command and the others count as they do on a real click.
        CGEvent::set_flags(Some(event), CGEventFlags(target.keys));
        // Events that do not come through the window server carry no time.
        CGEvent::set_timestamp(Some(event), (host_time_now().max(0.0) * 1e9) as u64);
        self.system.post(receiver.process, event);
    }
}

fn set(event: &CGEvent, field: CGEventField, value: i64) {
    CGEvent::set_integer_value_field(Some(event), field, value);
}

/// A mouse event for a window of another process, at `at` in global points.
///
/// `NSEvent` takes the place of an event for a window it does not know, such
/// as one of another process, for a point on the screen, and the event then
/// carries that point as its place in the window, measured from the top left
/// corner. So it is given the place in the window as if that were a point on
/// the screen. Setting the place afterwards does not work: it takes the
/// place in the window away again.
fn event_in_window(
    kind: NSEventType,
    at: (f64, f64),
    receiver: Receiver,
    press: Option<Press>,
) -> Option<Retained<CGEvent>> {
    let inside = (at.0 - receiver.origin.0, at.1 - receiver.origin.1);
    let make = |height: f64| {
        NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            CGPoint::new(inside.0, height - inside.1),
            NSEventModifierFlags::empty(),
            host_time_now().max(0.0),
            isize::try_from(receiver.window).ok()?,
            None,
            press.map_or(0, |press| press.number),
            press.map_or(0, |press| isize::from(press.clicks)),
            if press.is_some() { 1.0 } else { 0.0 },
        )?
        .CGEvent()
    };
    let is_there = |event: &CGEvent| {
        let made = CGEvent::location(Some(event));
        (made.x - inside.0).abs() < 1.0 && (made.y - inside.1).abs() < 1.0
    };
    // AppKit counts from the bottom of the main display.
    let height = CGDisplayBounds(CGMainDisplayID()).size.height;
    let event = make(height)?;
    if is_there(&event) {
        return Some(event);
    }
    // While the displays are being rearranged it can still have the height
    // from before. A click at a wrong place is worse than none, but a button
    // that never comes up is worse than one that does so at a wrong place.
    let made = CGEvent::location(Some(&event));
    let releases = [
        NSEventType::LeftMouseUp,
        NSEventType::RightMouseUp,
        NSEventType::OtherMouseUp,
    ];
    make(height + made.y - inside.1)
        .filter(|again| is_there(again))
        .or_else(|| releases.contains(&kind).then_some(event))
}

/// Where an input is in global points, on a source of `size` pixels that is at
/// `source`.
fn place(input: SourceInput, source: PointRect, size: Size) -> (f64, f64) {
    place_of_pixel(
        input.at,
        size,
        (source.x, source.y),
        (source.width, source.height),
    )
}

/// Whether a window of a display is one of an application: neither the
/// desktop with its icons nor one of the system's own, such as the menu bar.
fn takes_input(window: &WindowRecord) -> bool {
    window.layer >= 0 && (window.layer < SYSTEM_LAYERS || window.layer == MENU_LAYER)
}

fn covers(window: PointRect, display: PointRect) -> bool {
    window.x <= display.x
        && window.y <= display.y
        && window.x + window.width >= display.x + display.width
        && window.y + window.height >= display.y + display.height
}

impl<S: InputSystem> InputInjector for EventInput<S> {
    fn inject(&mut self, target: &InputTarget, input: SourceInput) -> Result<(), InputRefusal> {
        objc2::rc::autoreleasepool(|_| match input.input {
            PointerInput::Down { button, clicks } => self.down(target, input, button, clicks),
            PointerInput::Up { button } => self.up(target, input, button),
            PointerInput::Move => self.moved(target, input),
            PointerInput::Scroll { x, y } => self.scroll(target, input, x, y),
            PointerInput::Leave => {
                // The source is not told: the next thing that happens to it
                // comes from the user's real pointer.
                self.hovered = None;
                Ok(())
            }
        })
    }
}

/// Inputs written down instead of being given to a source.
pub(crate) type InputRecord = Arc<Mutex<Vec<SourceInput>>>;

/// Stands in for the system where the sources are generated pictures and
/// there is nothing to click.
pub(crate) struct Recorder(pub InputRecord);

impl InputInjector for Recorder {
    fn inject(&mut self, _target: &InputTarget, input: SourceInput) -> Result<(), InputRefusal> {
        lock(&self.0).push(input);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use ulo_core::{Point, Size};

    use super::*;

    const PROCESS: i32 = 4242;
    const OTHER: i32 = 4343;
    const DOCK: i32 = 4444;
    const DISPLAY: PointRect = PointRect {
        x: 0.0,
        y: 0.0,
        width: 1512.0,
        height: 982.0,
    };

    #[derive(Debug, Clone, Copy, PartialEq)]
    struct Posted {
        process: i32,
        window: i64,
        kind: CGEventType,
        /// In the window, from its top left corner.
        at: (f64, f64),
        clicks: i64,
        number: i64,
    }

    #[derive(Default)]
    struct Desk {
        permitted: bool,
        windows: Vec<WindowRecord>,
        prompts: Vec<i32>,
        dock: Option<i32>,
        posted: Vec<(i32, objc2_core_foundation::CFRetained<CGEvent>)>,
    }

    impl InputSystem for Desk {
        fn is_permitted(&mut self) -> bool {
            self.permitted
        }
        fn window(&mut self, id: u32) -> Option<WindowRecord> {
            self.windows.iter().find(|window| window.id == id).copied()
        }
        fn windows_on_screen(&mut self) -> Vec<WindowRecord> {
            self.windows
                .iter()
                .filter(|window| window.on_screen)
                .copied()
                .collect()
        }
        fn display(&mut self, id: u32) -> Option<PointRect> {
            (id == 1).then_some(DISPLAY)
        }
        fn is_security_prompt(&mut self, process: i32) -> bool {
            self.prompts.contains(&process)
        }
        fn is_dock(&mut self, process: i32) -> bool {
            self.dock == Some(process)
        }
        fn post(&mut self, process: i32, event: &CGEvent) {
            let event = CGEvent::new_copy(Some(event)).expect("copy");
            self.posted.push((process, event));
        }
    }

    const fn window(id: u32, process: i32, layer: i64, bounds: PointRect) -> WindowRecord {
        WindowRecord {
            id,
            process,
            layer,
            on_screen: true,
            shared: true,
            visible: true,
            bounds,
        }
    }

    const fn rect(x: f64, y: f64, width: f64, height: f64) -> PointRect {
        PointRect {
            x,
            y,
            width,
            height,
        }
    }

    fn injector(windows: Vec<WindowRecord>) -> EventInput<Desk> {
        EventInput::with_system(Desk {
            permitted: true,
            windows,
            ..Desk::default()
        })
    }

    /// The window 7 at (100, 50), 400x300 points, on a Retina display.
    fn one_window() -> EventInput<Desk> {
        injector(vec![window(7, PROCESS, 0, rect(100.0, 50.0, 400.0, 300.0))])
    }

    fn on_window() -> InputTarget {
        InputTarget {
            overlay: OverlayId(1),
            source: CaptureTarget::window(7),
            source_size: Size::new(800, 600),
            keys: 0,
            window: None,
            drift: Size::new(24, 24),
        }
    }

    fn on_display() -> InputTarget {
        InputTarget {
            overlay: OverlayId(1),
            source: CaptureTarget::monitor(1),
            source_size: Size::new(3024, 1964),
            keys: 0,
            window: None,
            drift: Size::new(24, 24),
        }
    }

    fn input(x: i32, y: i32, input: PointerInput) -> SourceInput {
        SourceInput {
            at: Point { x, y },
            input,
        }
    }

    const fn down(button: PointerButton, clicks: u8) -> PointerInput {
        PointerInput::Down { button, clicks }
    }

    const fn up(button: PointerButton) -> PointerInput {
        PointerInput::Up { button }
    }

    fn field(event: &CGEvent, field: CGEventField) -> i64 {
        CGEvent::integer_value_field(Some(event), field)
    }

    fn posted(injector: &EventInput<Desk>) -> Vec<Posted> {
        injector
            .system
            .posted
            .iter()
            .map(|(process, event)| {
                let at = CGEvent::location(Some(event));
                Posted {
                    process: *process,
                    window: field(event, CGEventField::MouseEventWindowUnderMousePointer),
                    kind: CGEvent::r#type(Some(event)),
                    at: (at.x, at.y),
                    clicks: field(event, CGEventField::MouseEventClickState),
                    number: field(event, CGEventField::MouseEventNumber),
                }
            })
            .collect()
    }

    #[test]
    fn a_double_click_arrives_at_the_point_in_the_window() {
        use PointerButton::Left;
        let mut injector = one_window();
        for (clicks, step) in [
            (1, down(Left, 1)),
            (1, up(Left)),
            (2, down(Left, 2)),
            (2, up(Left)),
        ] {
            injector
                .inject(&on_window(), input(200, 100, step))
                .expect("accepted");
            let last = *posted(&injector).last().expect("an event");
            assert_eq!((last.process, last.window), (PROCESS, 7));
            // Pixel 200 is the 100th point; its middle is a quarter further.
            assert_eq!(last.at, (100.25, 50.25));
            assert_eq!(last.clicks, clicks);
        }
        let posted = posted(&injector);
        let kinds: Vec<_> = posted.iter().map(|event| event.kind).collect();
        assert_eq!(
            kinds,
            [
                CGEventType::LeftMouseDown,
                CGEventType::LeftMouseUp,
                CGEventType::LeftMouseDown,
                CGEventType::LeftMouseUp
            ]
        );
        assert_eq!(posted[0].number, posted[1].number);
        assert_ne!(posted[1].number, posted[2].number);
    }

    #[test]
    fn events_carry_the_time_they_are_sent_at() {
        let mut injector = one_window();
        injector
            .inject(&on_window(), input(5, 5, PointerInput::Move))
            .expect("accepted");
        let (_, event) = &injector.system.posted[0];
        let sent = CGEvent::timestamp(Some(event)) as f64 / 1e9;
        assert!((host_time_now() - sent).abs() < 5.0);
    }

    #[test]
    fn a_drag_keeps_its_window_and_the_place_it_began_with() {
        use PointerButton::Right;
        let mut injector = one_window();
        let target = on_window();
        injector
            .inject(&target, input(0, 0, down(Right, 1)))
            .expect("accepted");
        // The application moves its window along with the pointer.
        injector.system.windows[0].bounds.x += 500.0;
        injector
            .inject(&target, input(100, 0, PointerInput::Move))
            .expect("accepted");
        // Nor does it matter that the source has grown meanwhile.
        let grown = InputTarget {
            source_size: Size::new(target.source_size.width * 2, target.source_size.height),
            ..target
        };
        injector
            .inject(&grown, input(100, 0, up(Right)))
            .expect("accepted");
        let events = posted(&injector);
        assert_eq!(events[1].kind, CGEventType::RightMouseDragged);
        // The pointer is where it would be without the move, which is left of
        // the window now.
        assert_eq!(events[1].at, (-449.75, 0.25));
        assert_eq!(events[2].kind, CGEventType::RightMouseUp);
        assert_eq!(events[2].at, (-449.75, 0.25));
        assert_eq!(
            field(&injector.system.posted[1].1, CGEventField::MouseEventDeltaX),
            50
        );
        // Afterwards the window is where it is now.
        injector
            .inject(&target, input(100, 0, down(Right, 1)))
            .expect("accepted");
        assert_eq!(posted(&injector)[3].at, (50.25, 0.25));
    }

    #[test]
    fn scrolling_goes_both_ways_in_pixels() {
        let mut injector = one_window();
        injector
            .inject(
                &on_window(),
                input(0, 0, PointerInput::Scroll { x: -3, y: 12 }),
            )
            .expect("accepted");
        let (process, event) = &injector.system.posted[0];
        assert_eq!(*process, PROCESS);
        assert_eq!(CGEvent::r#type(Some(event)), CGEventType::ScrollWheel);
        assert_eq!(
            field(event, CGEventField::ScrollWheelEventPointDeltaAxis1),
            12
        );
        assert_eq!(
            field(event, CGEventField::ScrollWheelEventPointDeltaAxis2),
            -3
        );
        for axis in [
            CGEventField::ScrollWheelEventDeltaAxis2,
            CGEventField::ScrollWheelEventDeltaAxis3,
            CGEventField::ScrollWheelEventPointDeltaAxis3,
        ] {
            assert_eq!(field(event, axis), 0, "nothing left from another event");
        }
        let at = CGEvent::location(Some(event));
        assert_eq!((at.x, at.y), (0.25, 0.25));
    }

    #[test]
    fn on_a_display_the_window_in_front_gets_the_input() {
        let own = std::process::id() as i32;
        let everything = DISPLAY;
        let mut injector = injector(vec![
            // The Dock's clear window and one of the app's own overlays.
            window(1, DOCK, 20, everything),
            window(2, own, 3, rect(0.0, 0.0, 600.0, 600.0)),
            // The menu bar.
            window(3, OTHER, 24, rect(0.0, 0.0, 1512.0, 24.0)),
            window(4, OTHER, 101, rect(40.0, 100.0, 50.0, 50.0)),
            window(5, PROCESS, 0, rect(0.0, 24.0, 300.0, 300.0)),
            window(6, OTHER, 0, rect(0.0, 24.0, 900.0, 700.0)),
            window(8, OTHER, -2_147_483_603, everything),
        ]);
        injector.system.dock = Some(DOCK);
        let mut hit = |x: i32, y: i32| {
            let target = on_display();
            let result = injector.inject(&target, input(x, y, down(PointerButton::Left, 1)));
            injector
                .inject(&target, input(x, y, up(PointerButton::Left)))
                .expect("a release is never refused");
            result.map(|()| {
                let last = *posted(&injector).last().expect("an event");
                (last.window, last.at)
            })
        };
        assert_eq!(hit(20, 60), Ok((5, (10.25, 6.25))));
        assert_eq!(
            hit(100, 240),
            Ok((4, (10.25, 20.25))),
            "a menu that is open"
        );
        assert_eq!(
            hit(1000, 1000),
            Ok((6, (500.25, 476.25))),
            "behind the app's own overlay"
        );
        assert_eq!(hit(20, 10), Err(InputRefusal::NotAccepted), "the menu bar");
        assert_eq!(
            hit(2900, 1900),
            Err(InputRefusal::NotAccepted),
            "the desktop"
        );
        // Another application's screen over everything is what the user
        // sees, not what is behind it.
        injector
            .system
            .windows
            .insert(0, window(9, OTHER, 25, everything));
        let target = on_display();
        assert_eq!(
            injector.inject(&target, input(20, 60, down(PointerButton::Left, 1))),
            Err(InputRefusal::NotAccepted)
        );
    }

    #[test]
    fn the_window_the_system_names_gets_the_input() {
        let everything = DISPLAY;
        let mut injector = injector(vec![
            // Lets the mouse through, which its record does not say.
            window(3, OTHER, 0, everything),
            window(4, OTHER, 24, rect(0.0, 0.0, 1512.0, 24.0)),
            window(5, PROCESS, 0, everything),
        ]);
        let mut hit = |window| {
            let target = InputTarget {
                window: Some(window),
                ..on_display()
            };
            let result = injector.inject(&target, input(20, 60, down(PointerButton::Left, 1)));
            injector
                .inject(&target, input(20, 60, up(PointerButton::Left)))
                .expect("a release is never refused");
            result.map(|()| posted(&injector).last().expect("an event").window)
        };
        assert_eq!(hit(5), Ok(5));
        assert_eq!(hit(4), Err(InputRefusal::NotAccepted));
        assert_eq!(hit(6), Err(InputRefusal::Failed), "it closed meanwhile");
    }

    #[test]
    fn only_presses_on_one_window_make_a_double_click() {
        let mut injector = injector(vec![
            window(4, OTHER, 0, rect(0.0, 0.0, 300.0, 300.0)),
            window(5, PROCESS, 0, rect(0.0, 0.0, 300.0, 300.0)),
        ]);
        let target = on_display();
        let mut click = |clicks| {
            for step in [down(PointerButton::Left, clicks), up(PointerButton::Left)] {
                injector
                    .inject(&target, input(9, 9, step))
                    .expect("accepted");
            }
            let last = *posted(&injector).last().expect("an event");
            // The first click closes the window in front.
            injector.system.windows.retain(|window| window.id != 4);
            (last.window, last.clicks)
        };
        assert_eq!(click(1), (4, 1));
        assert_eq!(click(2), (5, 1));
        assert_eq!(click(3), (5, 2));
        assert_eq!(click(1), (5, 1));
        assert_eq!(click(2), (5, 2));
    }

    #[test]
    fn scrolling_goes_to_the_window_in_front_right_away() {
        let mut injector = injector(vec![
            window(4, OTHER, 0, rect(100.0, 100.0, 50.0, 50.0)),
            window(5, PROCESS, 0, rect(0.0, 24.0, 900.0, 700.0)),
        ]);
        let target = on_display();
        // A scroll event does not give back its window. Each of the two is of
        // another process.
        for (at, expected) in [(100, PROCESS), (250, OTHER)] {
            for step in [PointerInput::Move, PointerInput::Scroll { x: 0, y: 5 }] {
                injector
                    .inject(&target, input(at, at, step))
                    .expect("accepted");
            }
            let last = *posted(&injector).last().expect("an event");
            assert_eq!(
                (last.process, last.kind),
                (expected, CGEventType::ScrollWheel)
            );
        }
    }

    #[test]
    fn what_may_not_be_clicked_is_refused_and_gets_no_event() {
        let refusal = |change: fn(&mut EventInput<Desk>)| {
            let mut injector = one_window();
            change(&mut injector);
            let target = on_window();
            let result = injector.inject(&target, input(9, 9, down(PointerButton::Left, 1)));
            // What follows a refused press is dropped without a word.
            for step in [PointerInput::Move, up(PointerButton::Left)] {
                injector
                    .inject(&target, input(9, 9, step))
                    .expect("only the press is refused");
            }
            assert!(posted(&injector).is_empty());
            result.expect_err("refused")
        };
        assert_eq!(
            refusal(|injector| injector.system.permitted = false),
            InputRefusal::PermissionMissing
        );
        assert_eq!(
            refusal(|injector| injector.system.windows[0].shared = false),
            InputRefusal::Protected
        );
        assert_eq!(
            refusal(|injector| injector.system.prompts.push(PROCESS)),
            InputRefusal::Protected
        );
        assert_eq!(
            refusal(|injector| injector.system.windows[0].on_screen = false),
            InputRefusal::SourceHidden
        );
        assert_eq!(
            refusal(|injector| injector.system.windows[0].process = std::process::id() as i32),
            InputRefusal::OwnWindow
        );
        assert_eq!(
            refusal(|injector| injector.system.windows.clear()),
            InputRefusal::Failed
        );
    }

    #[test]
    fn a_program_is_known_by_its_file_name() {
        let own = program_name(std::process::id() as i32).expect("a name");
        assert!(own.starts_with("ulo_platform_macos"), "{own}");
        assert_eq!(program_name(-1), None);
        assert!(!WindowServer.is_security_prompt(std::process::id() as i32));
    }
}
