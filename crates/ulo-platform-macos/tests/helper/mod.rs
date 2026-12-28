//! Another application for the interactive mode test: a process with one
//! window that writes down the mouse events its views get.
//!
//! The process is the test program itself, started again with
//! [`HELPER_VARIABLE`] set.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::{ClassType, DefinedClass, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSColor, NSEvent, NSEventType, NSResponder, NSView,
    NSWindow, NSWindowStyleMask,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSObject, NSProcessInfo, NSString};
use ulo_platform_macos::{MainThreadMarker, standalone};

pub const HELPER_VARIABLE: &str = "ULO_TEST_HELPER_WINDOW";

/// The size of the window's content, in points. Its left half answers the
/// first click on a window that is not in front, its right half does not,
/// like most of what applications draw themselves.
pub const CONTENT: (f64, f64) = (400.0, 300.0);

pub struct Half {
    name: &'static str,
    first_mouse: bool,
}

define_class!(
    // SAFETY: `NSView` may be subclassed, the overridden methods have no
    // further requirements, and `Half` does not implement `Drop`.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ULOTestHelperView"]
    #[ivars = Half]
    struct HelperView;

    impl HelperView {
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            self.ivars().first_mouse
        }
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            self.say("down", event);
        }
        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            self.say("drag", event);
        }
        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            self.say("up", event);
        }
        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            self.say("down", event);
        }
        #[unsafe(method(rightMouseUp:))]
        fn right_mouse_up(&self, event: &NSEvent) {
            self.say("up", event);
        }
        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            self.say("scroll", event);
        }
    }
);

define_class!(
    // SAFETY: `NSApplication` may be subclassed; no state is added.
    #[unsafe(super(NSApplication, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ULOTestHelperApplication"]
    struct HelperApplication;

    impl HelperApplication {
        #[unsafe(method(sendEvent:))]
        fn send_event(&self, event: &NSEvent) {
            let at = event.locationInWindow();
            say(&format!(
                "raw type {} window {} at {} {} active {}",
                event.r#type().0,
                event.windowNumber(),
                at.x,
                at.y,
                self.isActive()
            ));
            // SAFETY: forwards the unchanged argument to the superclass.
            unsafe { msg_send![super(self), sendEvent: event] }
        }
    }
);

/// Exploration of what reaches another application. Not for good.
pub mod probe {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::process::Command;
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    use objc2::rc::Retained;
    use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
    use objc2_core_foundation::{CFRetained, CGPoint, CGRect};
    use objc2_core_graphics::*;
    use objc2_foundation::NSProcessInfo;
    use ulo_platform_macos::{MainThreadMarker, standalone};

    /// A window of another process.
    #[derive(Debug, Clone, Copy)]
    pub struct Aim {
        pub pid: i32,
        pub window: isize,
        /// In global points.
        pub origin: (f64, f64),
    }

    type Event = CFRetained<CGEvent>;

    fn height() -> f64 {
        CGDisplayBounds(CGMainDisplayID()).size.height
    }

    fn native(aim: Aim, kind: NSEventType, at: (f64, f64)) -> Event {
        let event: Retained<NSEvent> = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind,
            CGPoint::new(at.0, height() - at.1),
            NSEventModifierFlags::empty(),
            NSProcessInfo::processInfo().systemUptime(),
            aim.window,
            None,
            7,
            1,
            1.0,
        )
        .expect("event");
        let made = event.CGEvent().expect("event");
        made.into()
    }

    fn post(aim: Aim, event: &CGEvent) {
        CGEvent::post_to_pid(aim.pid, Some(event));
    }

    fn set(event: &CGEvent, field: u32, value: i64) {
        CGEvent::set_integer_value_field(Some(event), CGEventField(field), value);
    }

    fn describe(event: &CGEvent) -> String {
        let at = CGEvent::location(Some(event));
        let fields: Vec<(u32, i64)> = (0..200)
            .map(|f| {
                (
                    f,
                    CGEvent::integer_value_field(Some(event), CGEventField(f)),
                )
            })
            .filter(|(_, value)| *value != 0)
            .collect();
        format!("at {} {} {fields:?}", at.x, at.y)
    }

    fn as_scroll(event: &CGEvent, by: i64) {
        CGEvent::set_type(Some(event), CGEventType::ScrollWheel);
        set(event, 11, by / 10);
        set(event, 88, 1);
        set(event, 93, by * 65536);
        set(event, 96, by);
    }

    fn scroll() -> Event {
        CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 2, -30, 0, 0)
            .expect("event")
    }

    /// `at` is a point in the window from its top left corner.
    pub fn all(aim: Aim, at: (f64, f64), mut said: impl FnMut(&str)) {
        use NSEventType as T;
        let global = CGPoint::new(aim.origin.0 + at.0, aim.origin.1 + at.1);
        let press = [T::LeftMouseDown, T::LeftMouseUp];
        said("before");
        for kind in press {
            let event = native(aim, kind, at);
            println!("    PROBE made {}", describe(&event));
            post(aim, &event);
        }
        said("local");
        for kind in press {
            let event = native(aim, kind, at);
            set(&event, 91, aim.window as i64);
            set(&event, 92, aim.window as i64);
            post(aim, &event);
        }
        said("local 91 92");
        for kind in press {
            let event = native(aim, kind, at);
            CGEvent::set_location(Some(&event), global);
            println!("    PROBE then {}", describe(&event));
            post(aim, &event);
        }
        said("local then global location");
        for kind in press {
            let event = native(aim, kind, at);
            CGEvent::set_flags(Some(&event), CGEventFlags::MaskShift);
            CGEvent::set_timestamp(
                Some(&event),
                (NSProcessInfo::processInfo().systemUptime() * 1e9) as u64,
            );
            post(aim, &event);
        }
        said("local with flags and time");
        for kind in [T::RightMouseDown, T::RightMouseUp] {
            post(aim, &native(aim, kind, at));
        }
        said("right");
        for kind in [T::OtherMouseDown, T::OtherMouseUp] {
            let event = native(aim, kind, at);
            set(&event, 3, 2);
            post(aim, &event);
        }
        said("middle");
        post(aim, &native(aim, T::LeftMouseDown, at));
        for step in 1..4 {
            let to = (at.0 + f64::from(step) * 5.0, at.1);
            post(aim, &native(aim, T::LeftMouseDragged, to));
        }
        post(aim, &native(aim, T::LeftMouseUp, (at.0 + 15.0, at.1)));
        said("drag");
        for step in 0..3 {
            let to = (at.0 + f64::from(step) * 5.0, at.1);
            post(aim, &native(aim, T::MouseMoved, to));
        }
        said("move");
        for (name, kind) in [("move", T::MouseMoved), ("press", T::LeftMouseDown)] {
            let event = native(aim, kind, at);
            as_scroll(&event, -30);
            println!("    PROBE made {}", describe(&event));
            post(aim, &event);
            said(&format!("scroll out of a {name}"));
        }
        let event = scroll();
        println!("    PROBE made {}", describe(&event));
        set(&event, 51, aim.window as i64);
        post(aim, &event);
        said("scroll 51 without a place");
        let event = scroll();
        set(&event, 51, aim.window as i64);
        CGEvent::set_location(Some(&event), CGPoint::new(at.0, at.1));
        post(aim, &event);
        said("scroll 51 then local");
        let event = scroll();
        CGEvent::set_location(Some(&event), global);
        let made = NSEvent::eventWithCGEvent(&event).and_then(|event| event.CGEvent());
        if let Some(made) = made {
            let made: Event = made.into();
            println!("    PROBE made {}", describe(&made));
            post(aim, &made);
        }
        said("scroll through NSEvent");
        let event = scroll();
        CGEvent::set_location(Some(&event), global);
        CGEvent::post(CGEventTapLocation::SessionEventTap, Some(&event));
        said("scroll through the session");
    }

    const PAGE: &str = "<!doctype html><title>ULO page</title><body style='height:4000px'><script>\
        let n=0;for(const t of ['mousedown','mouseup','click','contextmenu','mousemove','wheel'])\
        addEventListener(t,e=>fetch(`/ev?${n++}_${t}_x${e.clientX}_y${e.clientY}_sx${e.screenX}_sy${e.screenY}_b${e.button}_d${e.detail}_dy${e.deltaY}_s${e.shiftKey}`),{passive:true});\
        fetch('/ready_'+innerWidth+'_'+innerHeight)</script>";

    fn serve() -> (u16, Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listen");
        let port = listener.local_addr().expect("address").port();
        let (sender, asked) = channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (Ok(mut stream), sender) = (stream, sender.clone()) else {
                    continue;
                };
                std::thread::spawn(move || {
                    let mut buffer = [0u8; 4096];
                    let read = stream.read(&mut buffer).unwrap_or(0);
                    let line = String::from_utf8_lossy(&buffer[..read]);
                    let path = line.split(' ').nth(1).unwrap_or("").to_owned();
                    let body = if path.starts_with("/page") { PAGE } else { "" };
                    let _ = sender.send(path);
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                });
            }
        });
        (port, asked)
    }

    pub fn browser(
        mtm: MainThreadMarker,
        app: &str,
        mut find: impl FnMut(&str) -> Option<(isize, CGRect)>,
    ) {
        let (port, asked) = serve();
        let page = format!("http://127.0.0.1:{port}/page");
        let mut open = Command::new("open");
        if app == "Safari" {
            open.args(["-g", "-a", app, &page]);
        } else {
            open.args(["-g", "-n", "-a", app, "--args"]);
            open.args(["--user-data-dir=/tmp/ulo-probe", "--no-first-run"]);
            open.args(["--no-default-browser-check", "--new-window", &page]);
        }
        println!("    PROBE {app} opened {:?}", open.status());
        let mut ready = false;
        for _ in 0..60 {
            standalone::pump(mtm, Duration::from_millis(500));
            ready |= asked.try_iter().any(|path| path.starts_with("/ready"));
            if ready {
                break;
            }
        }
        standalone::pump(mtm, Duration::from_millis(2000));
        let pid = Command::new("pgrep")
            .args(["-n", "-x", app])
            .output()
            .ok()
            .and_then(|out| String::from_utf8(out.stdout).ok()?.trim().parse().ok());
        let found = find(app);
        println!("    PROBE {app} ready {ready} pid {pid:?} window {found:?}");
        let (Some(pid), Some((window, bounds))) = (pid, found) else {
            return;
        };
        let aim = Aim {
            pid,
            window,
            origin: (bounds.origin.x, bounds.origin.y),
        };
        all(aim, (300.0, 350.0), |name| {
            standalone::pump(mtm, Duration::from_millis(900));
            let lines: Vec<String> = asked.try_iter().collect();
            println!("    PROBE {app} {name}: {lines:#?}");
        });
        let _ = Command::new("kill").arg(pid.to_string()).status();
    }

    pub fn helper(mtm: MainThreadMarker, helper: &super::Helper) {
        let aim = Aim {
            pid: helper.process.id() as i32,
            window: helper.window as isize,
            origin: (60.0, height() - 60.0 - 332.0),
        };
        for (half, at) in [("left", (50.0, 232.0)), ("right", (350.0, 232.0))] {
            all(aim, at, |name| {
                standalone::pump(mtm, Duration::from_millis(500));
                let lines: Vec<String> = helper.said.try_iter().collect();
                println!("    PROBE {half} {name}: {lines:#?}");
            });
        }
    }
}

impl HelperView {
    /// One line for one event, with positions in points from the top left
    /// corner of the window's content.
    fn say(&self, kind: &str, event: &NSEvent) {
        let at = event.locationInWindow();
        let scrolls = event.r#type() == NSEventType::ScrollWheel;
        let (clicks, button) = if scrolls {
            (0, 0)
        } else {
            (event.clickCount(), event.buttonNumber())
        };
        let (dx, dy) = if scrolls {
            (event.scrollingDeltaX(), event.scrollingDeltaY())
        } else {
            (0.0, 0.0)
        };
        let age = NSProcessInfo::processInfo().systemUptime() - event.timestamp();
        say(&format!(
            "input {kind} {} {} {} {clicks} {button} {dx} {dy} {age}",
            self.ivars().name,
            at.x,
            CONTENT.1 - at.y,
        ));
    }
}

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    if writeln!(out, "ulo-helper {line}").is_err() || out.flush().is_err() {
        // Nobody listens any more: the test is over.
        std::process::exit(0);
    }
}

/// What the helper process does. Does not return.
pub fn run() -> ! {
    let mtm = MainThreadMarker::new().expect("the helper starts on the main thread");
    // SAFETY: the shared application is made of the class it is first asked of.
    let _: Retained<NSApplication> =
        unsafe { msg_send![HelperApplication::class(), sharedApplication] };
    let mtm = standalone::init().unwrap_or(mtm);
    let rect = CGRect::new(CGPoint::new(60.0, 60.0), CGSize::new(CONTENT.0, CONTENT.1));
    // SAFETY: created on the main thread and kept until the process ends.
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            rect,
            NSWindowStyleMask::Titled,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // SAFETY: this function owns the window.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&NSString::from_str("ULO input helper"));
    window.setBackgroundColor(Some(&NSColor::systemTealColor()));
    let content = window.contentView().expect("a content view");
    for (name, first_mouse, x) in [("left", true, 0.0), ("right", false, CONTENT.0 / 2.0)] {
        let half = CGRect::new(
            CGPoint::new(x, 0.0),
            CGSize::new(CONTENT.0 / 2.0, CONTENT.1),
        );
        let view = HelperView::alloc(mtm).set_ivars(Half { name, first_mouse });
        // SAFETY: the designated initialiser of the superclass, called once.
        let view: Retained<HelperView> = unsafe { msg_send![super(view), initWithFrame: half] };
        content.addSubview(&view);
    }
    window.orderFrontRegardless();
    say(&format!("window {}", window.windowNumber()));
    NSApplication::sharedApplication(mtm).run();
    std::process::exit(0);
}

/// A mouse event as the helper got it.
#[derive(Debug, Clone, PartialEq)]
pub struct Got {
    pub kind: String,
    pub half: String,
    pub at: (f64, f64),
    pub clicks: i64,
    pub button: i64,
    pub scrolled: (f64, f64),
    /// How long before its arrival the event says it happened, in seconds.
    pub age: f64,
}

impl Got {
    fn parse(line: &str) -> Option<Self> {
        let mut words = line.split(' ');
        let (kind, half) = (words.next()?.to_owned(), words.next()?.to_owned());
        let numbers: Vec<f64> = words.map_while(|word| word.parse().ok()).collect();
        let &[x, y, clicks, button, dx, dy, age] = numbers.as_slice() else {
            return None;
        };
        Some(Self {
            kind,
            half,
            at: (x, y),
            clicks: clicks as i64,
            button: button as i64,
            scrolled: (dx, dy),
            age,
        })
    }
}

/// The helper as the test sees it. Ends with the test.
pub struct Helper {
    process: Child,
    said: Receiver<String>,
    pub window: u64,
}

impl Helper {
    pub fn start() -> Self {
        let mut process = Command::new(std::env::current_exe().expect("this program"))
            .env(HELPER_VARIABLE, "1")
            .stdout(Stdio::piped())
            .spawn()
            .expect("start the helper");
        let output = BufReader::new(process.stdout.take().expect("the helper's output"));
        let (sender, said) = mpsc::channel();
        std::thread::spawn(move || {
            for line in output.lines().map_while(Result::ok) {
                if let Some(line) = line.strip_prefix("ulo-helper ")
                    && sender.send(line.to_owned()).is_err()
                {
                    break;
                }
            }
        });
        let first = said
            .recv_timeout(Duration::from_secs(20))
            .expect("the helper shows its window");
        let window = first
            .strip_prefix("window ")
            .and_then(|id| id.parse().ok())
            .expect("the helper names its window first");
        Self {
            process,
            said,
            window,
        }
    }

    /// The events that arrived, waiting until there are `count` of them or
    /// `patience` runs out. Serves AppKit meanwhile.
    pub fn got(&self, mtm: MainThreadMarker, count: usize, patience: Duration) -> Vec<Got> {
        let deadline = Instant::now() + patience;
        let mut got = Vec::new();
        while got.len() < count && Instant::now() < deadline {
            standalone::pump(mtm, Duration::from_millis(20));
            got.extend(
                self.said
                    .try_iter()
                    .filter_map(|line| Got::parse(line.strip_prefix("input ")?)),
            );
        }
        got
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}
