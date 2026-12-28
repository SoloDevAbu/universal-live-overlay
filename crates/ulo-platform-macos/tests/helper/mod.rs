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
pub fn probe(mtm: MainThreadMarker, helper: &Helper) {
    use objc2_app_kit::NSEventModifierFlags;
    use objc2_core_graphics::*;
    let pid = helper.process.id() as i32;
    let at = CGPoint::new(110.0, 0.0);
    let height = CGDisplayBounds(CGMainDisplayID()).size.height;
    // The window's content is 300 high and 60 above the bottom.
    let at = CGPoint::new(at.x, height - 60.0 - 100.0);
    let inside = CGPoint::new(50.0, 100.0);
    let stamp = |event: &CGEvent| {
        let now = NSProcessInfo::processInfo().systemUptime();
        CGEvent::set_timestamp(Some(event), (now * 1e9) as u64);
    };
    let window = helper.window as i64;
    let set = |event: &CGEvent, field: u32| {
        CGEvent::set_integer_value_field(Some(event), CGEventField(field), window);
    };
    let plain =
        |kind| CGEvent::new_mouse_event(None, kind, at, CGMouseButton::Left).expect("event");
    let native = |kind| {
        NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
            kind, inside, NSEventModifierFlags::empty(),
            NSProcessInfo::processInfo().systemUptime(), window as isize, None, 1, 1, 1.0,
        )
        .and_then(|event| event.CGEvent())
        .expect("event")
    };
    let kinds = [CGEventType::LeftMouseDown, CGEventType::LeftMouseUp];
    let native_kinds = [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp];
    let report = |name: &str| {
        standalone::pump(mtm, Duration::from_millis(700));
        let lines: Vec<String> = helper.said.try_iter().collect();
        println!("    PROBE {name}: {lines:#?}");
    };
    report("before");
    for (name, fields, stamped) in [
        ("plain", &[][..], false),
        ("plain stamped", &[][..], true),
        ("91 92", &[91, 92][..], false),
        ("91 92 stamped", &[91, 92][..], true),
        ("51", &[51][..], true),
        ("51 91 92", &[51, 91, 92][..], true),
    ] {
        for kind in kinds {
            let event = plain(kind);
            for field in fields {
                set(&event, *field);
            }
            if stamped {
                stamp(&event);
            }
            CGEvent::post_to_pid(pid, Some(&event));
        }
        report(name);
    }
    for kind in native_kinds {
        let event = native(kind);
        let loc = CGEvent::location(Some(&event));
        let fields: Vec<(u32, i64)> = (0..200)
            .map(|field| {
                (
                    field,
                    CGEvent::integer_value_field(Some(&event), CGEventField(field)),
                )
            })
            .filter(|(_, value)| *value != 0)
            .collect();
        println!(
            "    PROBE native event at {} {} fields {fields:?}",
            loc.x, loc.y
        );
        CGEvent::post_to_pid(pid, Some(&event));
    }
    report("native");
    for kind in native_kinds {
        let event = native(kind);
        CGEvent::set_location(Some(&event), at);
        set(&event, 91);
        set(&event, 92);
        CGEvent::post_to_pid(pid, Some(&event));
    }
    report("native moved 91 92");
    let scroll = CGEvent::new_scroll_wheel_event2(None, CGScrollEventUnit::Pixel, 2, -30, 0, 0)
        .expect("event");
    CGEvent::set_location(Some(&scroll), at);
    CGEvent::post_to_pid(pid, Some(&scroll));
    report("scroll");
    set(&scroll, 51);
    set(&scroll, 91);
    set(&scroll, 92);
    CGEvent::post_to_pid(pid, Some(&scroll));
    report("scroll with window");
    for kind in kinds {
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&plain(kind)));
    }
    report("through the session");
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
