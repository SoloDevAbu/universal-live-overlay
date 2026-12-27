//! Getting work onto the main thread, where AppKit lives, from the worker
//! threads the capture engine calls a backend on.

use std::mem::ManuallyDrop;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2::rc::autoreleasepool;

/// How long a worker waits for the main thread. The main thread of a healthy
/// app answers within a frame; a wait this long means it is blocked, and
/// failing the one call is better than hanging the engine behind it.
pub(crate) const MAIN_THREAD_TIMEOUT: Duration = Duration::from_secs(5);

/// The main thread did not run the work in time. The work will not run later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MainThreadBusy;

/// Runs `job` on the main thread and waits for its result.
///
/// Called on the main thread itself, the job runs at once. From any other
/// thread it is queued on the main dispatch queue, which the application's
/// run loop serves. A job that has not started when the wait ends is
/// cancelled; one that is running is waited for, so a job never completes
/// behind the caller's back.
pub(crate) fn on_main<R, F>(job: F) -> Result<R, MainThreadBusy>
where
    R: Send + 'static,
    F: FnOnce(MainThreadMarker) -> R + Send + 'static,
{
    if let Some(mtm) = MainThreadMarker::new() {
        return Ok(autoreleasepool(|_| job(mtm)));
    }
    // `claimed` is taken by whichever side moves first: the job when it
    // starts, or the caller when it gives up.
    let claimed = Arc::new(AtomicBool::new(false));
    let (sender, receiver) = mpsc::channel();
    let job_claim = claimed.clone();
    DispatchQueue::main().exec_async(move || {
        if job_claim.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let result = autoreleasepool(|_| job(mtm));
        // When the caller is gone the result is dropped here, on the main
        // thread, which is where AppKit objects must be released.
        let _ = sender.send(result);
    });
    match receiver.recv_timeout(MAIN_THREAD_TIMEOUT) {
        Ok(result) => Ok(result),
        Err(_) if claimed.swap(true, Ordering::SeqCst) => {
            // The job started just before the deadline. Wait for it.
            receiver.recv().map_err(|_| MainThreadBusy)
        }
        Err(_) => Err(MainThreadBusy),
    }
}

/// A value that may only be used on the main thread, inside a handle that
/// may travel between threads.
///
/// The engine holds overlay surfaces on worker threads, while the window
/// behind each one belongs to AppKit. The value is reached only with a
/// [`MainThreadMarker`], and it is dropped on the main thread wherever the
/// handle itself is dropped.
pub(crate) struct MainBound<T: 'static>(ManuallyDrop<T>);

// SAFETY: the value is only reachable through `get`, which demands proof of
// running on the main thread, and `Drop` moves it to the main thread before
// dropping it. Other threads only ever move the handle.
unsafe impl<T> Send for MainBound<T> {}
// SAFETY: see above; a shared reference gives no access off the main thread.
unsafe impl<T> Sync for MainBound<T> {}

impl<T> MainBound<T> {
    pub(crate) fn new(_mtm: MainThreadMarker, value: T) -> Self {
        Self(ManuallyDrop::new(value))
    }

    pub(crate) fn get(&self, _mtm: MainThreadMarker) -> &T {
        &self.0
    }
}

impl<T> std::fmt::Debug for MainBound<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MainBound")
    }
}

struct SendToMain<T>(T);
// SAFETY: the wrapped value is created by `MainBound::drop` and only
// unwrapped, and dropped, by a block running on the main thread.
unsafe impl<T> Send for SendToMain<T> {}

impl<T: 'static> Drop for MainBound<T> {
    fn drop(&mut self) {
        // SAFETY: the value is taken exactly once, here, and never used again.
        let value = unsafe { ManuallyDrop::take(&mut self.0) };
        if MainThreadMarker::new().is_some() {
            drop(value);
            return;
        }
        // Not waited for: dropping must never block or fail. When the app is
        // shutting down and the main queue is no longer served, the value is
        // released with the process.
        let value = SendToMain(value);
        DispatchQueue::main().exec_async(move || {
            let value = value;
            autoreleasepool(|_| drop(value.0));
        });
    }
}
