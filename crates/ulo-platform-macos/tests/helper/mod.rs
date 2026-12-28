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
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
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
        #[unsafe(method(otherMouseDown:))]
        fn other_mouse_down(&self, event: &NSEvent) {
            self.say("down", event);
        }
        #[unsafe(method(otherMouseUp:))]
        fn other_mouse_up(&self, event: &NSEvent) {
            self.say("up", event);
        }
        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            self.say("scroll", event);
        }
    }
);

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
