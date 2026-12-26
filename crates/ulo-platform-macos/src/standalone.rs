//! Support for binaries that are not the Tauri application: the example, the
//! benchmark harness and the integration tests. The real application gets its
//! `NSApplication` and run loop from Tauri and needs none of this.

use std::time::{Duration, Instant};

use objc2::MainThreadMarker;
use objc2::rc::autoreleasepool;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use objc2_foundation::{NSDate, NSRunLoop};
use objc2_quartz_core::CATransaction;

/// Prepares AppKit in a plain command line process so it can own windows.
/// Returns `None` when not called on the main thread.
pub fn init() -> Option<MainThreadMarker> {
    let mtm = MainThreadMarker::new()?;
    let app = NSApplication::sharedApplication(mtm);
    // No Dock icon and no menu bar, like a background utility.
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    app.finishLaunching();
    Some(mtm)
}

/// Lets AppKit and Core Animation work for `duration`. Window and layer
/// changes reach the window server only while the main run loop turns.
pub fn pump(_mtm: MainThreadMarker, duration: Duration) {
    const SLICE: Duration = Duration::from_millis(10);
    let deadline = Instant::now() + duration;
    loop {
        let now = Instant::now();
        if now >= deadline {
            return;
        }
        let slice = SLICE.min(deadline - now);
        with_autorelease_pool(|| {
            CATransaction::flush();
            let until = NSDate::dateWithTimeIntervalSinceNow(slice.as_secs_f64());
            NSRunLoop::currentRunLoop().runUntilDate(&until);
        });
        // A run loop with nothing to wait for returns at once. Sleep the
        // rest of the slice so waiting never turns into a busy loop.
        if let Some(rest) = slice.checked_sub(now.elapsed()) {
            std::thread::sleep(rest);
        }
    }
}

/// Runs `work` and then releases the temporary Objective-C objects it left
/// behind. `NSApplication`'s event loop does this once per event; a process
/// without that loop must do it itself, or windows and their GPU resources
/// stay alive after they are dropped.
pub fn with_autorelease_pool<R>(work: impl FnOnce() -> R) -> R {
    autoreleasepool(|_| work())
}
